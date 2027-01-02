//! Cases that can wait for days. Each turn runs from the top of the newest case, and what its
//! steps have done before is given to them from the file.

use std::collections::BTreeMap;

use rusqlite::params;

use super::{Engine, Res};
use crate::program::{Case, Plan, Program, Takes};
use crate::store::{Fault, json, next_turn};
use crate::turn::{End, Frame, Turn, Who};
use crate::work::{Desk, Flow, LIVE, Programs};

/// A piece of work that is ready, if it belongs to a flow.
pub(super) struct FlowWork {
    pub(super) id: i64,
    pub(super) agent: i64,
    pub(super) name: String,
    pub(super) hash: String,
    pub(super) frame: String,
    pub(super) event: Option<i64>,
    pub(super) flow: i64,
}

/// Finds a case by the words that it is saved under.
pub(super) fn find<'p>(
    program: &'p Program,
    kind: &str,
    name: &str,
) -> Option<(usize, &'p Case, &'p Plan)> {
    let cases = program.agent(kind)?.cases.iter().enumerate();
    cases
        .filter_map(|(i, c)| Some((i, c, c.plan.as_ref()?)))
        .find(|(_, _, p)| p.name == name)
}

impl Engine {
    pub(super) fn step_flow(&self, w: FlowWork) -> Res<()> {
        let kind = self.kind(w.agent)?;
        let Some(flow) = self.write("a look at a flow", |desk| desk.flow(w.flow))? else {
            return Ok(());
        };
        let bytes = w.frame.len();
        let mut frame = Frame::read(&w.frame)?;
        if matches!(flow.state.as_str(), "reverted" | "cancelled" | "closed") {
            return self.tell_next(&w, frame);
        }
        let newest = self.newest();
        // Only code in the middle of a turn, and a tool that runs, end with the old program.
        let (program, hash) = match frame.is_at_top() {
            true => (newest.clone(), self.newest.borrow().0.clone()),
            false => (self.library.get(&self.conn, &w.hash)?, w.hash.clone()),
        };
        let Some((place, case, plan)) = find(&program, &kind, &flow.name) else {
            return self.write("a flow without its case", |desk| {
                desk.mark_flow(flow.id, "gone", &flow.step, None)
            });
        };
        if frame.is_at_top() {
            // Saved by itself, so that it stays if the turn fails.
            self.write("what a step waited for", |desk| -> Res<()> {
                if let Some((flow, entry, read)) = frame.arrived() {
                    match read {
                        Some((key, v)) => frame.keep_read(key, v),
                        None => desk.keep(flow, &entry)?,
                    }
                }
                desk.tx
                    .prepare_cached("UPDATE karta_work SET frame = ?2, program = ?3 WHERE id = ?1")?
                    .execute(params![w.id, json(&frame), hash])?;
                Ok(())
            })?;
        }
        if let Some(log) = frame.log_mut() {
            log.finals = !plan.transaction;
        }
        let open = frame.open().map(|o| o.turn);
        let before = frame.clone();
        let result = self.write("a turn", |desk| -> Result<(), Fault> {
            let who = Who {
                agent: w.agent,
                kind: &kind,
                work: Some(w.id),
                event: w.event,
                turn: match open {
                    Some(turn) => turn,
                    None => next_turn(desk.tx)?,
                },
            };
            let mut turn = Turn::new(desk, &program, &newest, Some(who));
            let end = turn.run_part(&case.code, &mut frame, bytes)?;
            let step = frame.step().to_string();
            turn.rest(&mut frame, &end)?;
            let over = matches!(end, End::Done | End::Cancelled);
            if !plan.transaction
                && !plan.steps.is_empty()
                && step.is_empty()
                && end != End::Moved
                && !frame.is_called()
            {
                // The steps so far are final.
                desk.forget(w.id)?;
                desk.let_go(flow.id, None)?;
            }
            let saved = match over {
                true => None,
                false => Some(turn.save(&frame)?),
            };
            self.pause_work(desk, w.id, &end, saved)?;
            let touched = std::mem::take(&mut turn.touched);
            if end == End::Cancelled {
                let taken = desk.take_back_all(w.agent, w.id)?;
                self.settle_all(desk, w.agent, taken.stopped)?;
                for left in taken.left {
                    desk.report(w.agent, &left)?;
                }
                desk.mark_flow(flow.id, "cancelled", &step, None)?;
                desk.clean_up(w.id)?;
            } else if over {
                desk.forget(w.id)?;
                desk.let_go(flow.id, None)?;
                let passed = frame.log().is_some_and(|l| l.passed);
                let state = if passed { "passed" } else { "done" };
                desk.mark_flow(flow.id, state, "", None)?;
                desk.clean_up(w.id)?;
                match (passed, &plan.when) {
                    (true, _) => pass_on(desk, &flow, plan, place + 1)?,
                    (false, Takes::Time) => {}
                    (false, _) => desk.inner_done(&flow)?,
                }
            } else {
                desk.mark_flow(flow.id, "open", &step, None)?;
            }
            if let End::Given(result) = end {
                desk.end_call(&newest, w.id, result)?;
            }
            self.settle_all(desk, w.agent, touched)?;
            desk.settle(w.agent, &w.name)?;
            Ok(())
        });
        match result {
            Ok(()) => Ok(()),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => {
                // Where it stood when it failed.
                let step = frame.step().to_string();
                self.write("a failed flow", |desk| {
                    self.fail_flow(desk, &w, &flow, plan, (before.clone(), &step), &why)
                })
            }
        }
    }

    /// Takes back what the case has done, or only its last step without a transaction.
    fn fail_flow(
        &self,
        desk: &Desk,
        w: &FlowWork,
        flow: &Flow,
        plan: &Plan,
        (mut frame, step): (Frame, &str),
        why: &str,
    ) -> Res<()> {
        let place = desk.place();
        desk.drop_thinks(w.id)?;
        desk.close_questions(w.id, None)?;
        self.end_inner(desk, flow.id, (false, None))?;
        let taken = desk.take_back_all(w.agent, w.id)?;
        self.settle_all(desk, w.agent, taken.stopped)?;
        desk.clear_answers(flow.id, (!plan.transaction).then_some(step))?;
        frame.start_over();
        desk.tx
            .prepare_cached(
                "UPDATE karta_work SET state = 'failed', frame = ?2, think = NULL, action = NULL
                 WHERE id = ?1",
            )?
            .execute(params![w.id, json(&frame)])?;
        let state = match plan.transaction {
            true => "reverted",
            false => "failed",
        };
        desk.mark_flow(flow.id, state, step, Some(why))?;
        desk.clean_up(w.id)?;
        desk.settle(w.agent, &w.name)?;
        let at = match step.is_empty() {
            true => String::new(),
            false => format!(" at the step `{step}`"),
        };
        let end = match plan.transaction {
            true => " What it had done was taken back",
            false => "",
        };
        desk.report(
            w.agent,
            &format!(
                "The case `{}` (flow {}) stopped{at}: {why}{place}.{end}",
                flow.name,
                flow.id,
                why = why.trim_end_matches('.')
            ),
        )?;
        for left in taken.left {
            desk.report(w.agent, &left)?;
        }
        if plan.transaction {
            self.tell_all(desk, w.agent, w.id, flow.id, frame, None)?;
        }
        Ok(())
    }

    /// Fits the open flows to the program that is the newest now. Gives a line for each case
    /// whose open flows will go on in another way.
    pub(super) fn refit_flows(&self) -> Res<Vec<String>> {
        let newest = self.newest();
        let hash = self.newest.borrow().0.clone();
        self.write("the open flows", |desk| -> Res<Vec<String>> {
            // One whose case was gone may come back to the very program it began with.
            let sql = format!(
                "SELECT f.id, f.name, f.state, f.step, a.kind, w.id, w.program, w.frame
                 FROM karta_flows f JOIN karta_agents a ON a.id = f.agent
                 JOIN karta_work w ON w.id = f.work
                 WHERE f.state IN {LIVE} AND (w.program <> ?1 OR f.state = 'gone') ORDER BY f.id"
            );
            type Row = (
                i64,
                String,
                String,
                String,
                String,
                i64,
                String,
                Option<String>,
            );
            let rows: Vec<Row> = desk
                .tx
                .prepare(&sql)?
                .query_map([&hash], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                })?
                .collect::<Result<_, _>>()?;
            let mut lines: BTreeMap<String, Vec<i64>> = BTreeMap::new();
            for (id, name, state, step, kind, work, old, frame) in rows {
                let now = find(&newest, &kind, &name);
                let old = self.library.get(&self.conn, &old)?;
                let was = find(&old, &kind, &name);
                match (&now, state.as_str()) {
                    (None, "open") => desk.mark_flow(id, "gone", &step, None)?,
                    (Some(_), "gone") => desk.mark_flow(id, "open", &step, None)?,
                    _ => {}
                }
                let frame = frame.as_deref().map(Frame::read).transpose()?;
                if now.is_some()
                    && let Some(mut frame) = frame.filter(Frame::is_at_top)
                {
                    // The new case may ask in another way, or not at all.
                    frame.look_again();
                    desk.tx
                        .prepare_cached(
                            "UPDATE karta_work SET state = 'ready', frame = ?2
                                 WHERE id = ?1 AND (state = 'asking' OR state = 'waiting'
                                   AND id IN (SELECT work FROM karta_waits))",
                        )?
                        .execute(params![work, json(&frame)])?;
                    desk.drop_wait(work)?;
                    desk.tx
                        .prepare_cached("UPDATE karta_work SET program = ?2 WHERE id = ?1")?
                        .execute(params![work, hash])?;
                }
                let how = match state == "gone" && now.is_some() {
                    true => Some("is in this program again, so they go on".into()),
                    false => changed(was.map(|w| w.1), now.map(|n| n.1)),
                };
                if let Some(how) = how {
                    let line = format!("`{name}` of {kind} {how}");
                    lines.entry(line).or_default().push(id);
                }
            }
            let one = |(line, ids): (String, Vec<i64>)| {
                let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
                let flows = if ids.len() == 1 { "flow" } else { "flows" };
                format!("{flows} {}: {line}", ids.join(", "))
            };
            Ok(lines.into_iter().map(one).collect())
        })
    }
}

/// What is different for a flow that is open. Nothing if the case says the same.
fn changed(was: Option<&Case>, now: Option<&Case>) -> Option<String> {
    let Some(now) = now else {
        return Some("is not in this program any more, so they wait".into());
    };
    let was = was?;
    let text = |c: &Case| c.plan.as_ref().map(|p| p.text.clone());
    if text(was) == text(now) {
        return None;
    }
    let names = |c: &Case| -> Vec<String> {
        let steps = c.plan.iter().flat_map(|p| &p.steps);
        steps.map(|s| s.name.clone()).collect()
    };
    let (old, new) = (names(was), names(now));
    let only = |a: &[String], b: &[String]| -> Vec<String> {
        let all = a.iter().filter(|n| !b.contains(n));
        all.map(|n| format!("`{n}`")).collect()
    };
    let (gone, added) = (only(&old, &new), only(&new, &old));
    let mut parts = Vec::new();
    if !added.is_empty() {
        parts.push(format!("has the new steps {}", added.join(", ")));
    }
    if !gone.is_empty() {
        parts.push(format!("no longer has the steps {}", gone.join(", ")));
    }
    Some(match parts.is_empty() {
        true => "was changed, with the same steps".into(),
        false => parts.join(" and "),
    })
}

/// The message goes on as if the case had not matched.
fn pass_on(desk: &Desk, flow: &Flow, plan: &Plan, next: usize) -> Res<()> {
    let event = flow.event;
    let (think, step): (Option<i64>, usize) = desk
        .tx
        .prepare_cached("SELECT think, step FROM karta_events WHERE seq = ?1")?
        .query_row([event], |r| Ok((r.get(0)?, r.get(1)?)))?;
    // The AI has chosen only after all that needs no AI was looked at.
    let stage = match think.is_some() || matches!(plan.when, Takes::Meaning(_)) {
        true => "deliver",
        false => "cases",
    };
    // A case inside one that was open already was looked at before all others. If this message
    // has opened the outer one, those before it have had their turn.
    let next = match desk.outer_of(flow.id)? {
        Some(outer) if desk.flow(outer)?.is_none_or(|f| f.event != event) => step,
        _ => next,
    };
    desk.tx
        .prepare_cached(
            "UPDATE karta_events SET stage = ?3, outcome = NULL, handled = 0, step = ?2, tries = 0
             WHERE seq = ?1",
        )?
        .execute(params![event, next, stage])?;
    Ok(())
}

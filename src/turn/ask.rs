//! What a turn asks the AI for.

use rusqlite::params;

use super::{Frame, Res, Turn, Who, error};
use crate::adapters::{Attached, ToolInfo};
use crate::ai::{self, Asker, History, Question, Shape};
use crate::gate;
use crate::moves::Message;
use crate::program::{Ask, FIRST_SLOT};
use crate::value::Value;

/// What became of a text that is to be sent.
pub(super) enum Written {
    Now(Vec<Value>),
    /// The same for a text that its reader has seen being written.
    Live(Vec<Value>),
    /// The AI writes it first.
    Ask(i64),
    /// There is none, and the code goes on.
    Nothing,
}

impl Turn<'_> {
    /// The inputs of an action that sends a text. A text that the AI still has to write is
    /// asked for here, and the instruction runs again once the answer is there.
    pub(super) fn written(
        &mut self,
        f: &mut Frame,
        action: &str,
        mut args: Vec<Value>,
        read: bool,
    ) -> Res<Written> {
        let live = std::mem::take(&mut f.now.live);
        match args.get(1) {
            Some(Value::Stream(q)) => {
                let id = self.ask_live(action, &args[0], q)?;
                self.let_go_before(f, &args[0])?;
                f.now.live = true;
                f.push(args.swap_remove(0));
                f.now.pc -= 1;
                return Ok(Written::Ask(id));
            }
            Some(Value::Variant(name, text)) if name == "Answer" => {
                args[1] = text.as_deref().cloned().unwrap_or(Value::Unit);
            }
            // A `reply` did all there was to do with moves.
            Some(Value::Variant(name, _)) if name == ai::NOTHING => {
                f.push(Value::Unit);
                return Ok(Written::Nothing);
            }
            Some(other @ Value::Variant(..)) => {
                let why = format!(
                    "There is no text to send: an AI call {}",
                    self.desk.ending(other)
                );
                if read {
                    f.push(Value::variant("Failed", Some(Value::Text(why))));
                } else {
                    self.desk.report(self.who()?.agent, &why)?;
                    f.push(Value::Unit);
                }
                return Ok(Written::Nothing);
            }
            _ => {}
        }
        Ok(match live {
            true => Written::Live(args),
            false => Written::Now(args),
        })
    }

    /// Asks for an action after the messages that it must not overtake. `live`: its reader has
    /// seen it being written, so it does not wait.
    pub(super) fn act_in_order(
        &mut self,
        f: &mut Frame,
        action: &str,
        names: Option<&[String]>,
        args: Vec<Value>,
        read: bool,
        live: bool,
    ) -> Res<(i64, Option<Value>)> {
        let to = args.first().filter(|_| live || read && action == "send");
        let to = to.cloned();
        if let Some(to) = &to {
            self.let_go_before(f, to)?;
        }
        let asked = self.act(f, action, names, args, read)?;
        if let Some(to) = to.filter(|_| live) {
            self.let_go_before(f, &to)?;
        }
        Ok(asked)
    }

    /// What this person should have seen before the next message goes out.
    fn let_go_before(&self, f: &Frame, to: &Value) -> Res<()> {
        if let (Some(work @ ..0), Value::Person(person)) = (f.flow_id(), to) {
            self.desk.let_go(work, Some(person))?;
        }
        Ok(())
    }

    pub(super) fn think(&mut self, f: &mut Frame, parts: Vec<Value>) -> Res<i64> {
        let mut question = Question::default();
        self.add(f, &mut question, parts)?;
        self.ask(&question)
    }

    /// Records go to the AI with their fields, as the person for whom this runs may see them.
    fn add(&mut self, f: &mut Frame, question: &mut Question, parts: Vec<Value>) -> Res<()> {
        match self.open_ids(f, Value::Context(parts))? {
            Value::Context(parts) => question.add(&parts),
            other => question.add(&[other]),
        }
        Ok(())
    }

    fn ask(&mut self, question: &Question) -> Res<i64> {
        let who = self.who()?;
        if who.work.is_none() {
            return error("A case cannot use the AI");
        }
        self.spend(question.weight())?;
        let asker = Asker {
            agent: who.agent,
            work: who.work,
            event: who.event,
        };
        Ok(self.desk.ask(asker, question)?)
    }

    /// A `think` with a form, tools or a stream. Gives `None` for a stream, which is asked
    /// for only when it is sent.
    pub(super) fn think_more(&mut self, ask: &Ask, f: &mut Frame) -> Res<Option<i64>> {
        let who = self.who()?;
        let turns = match ask.turns.then(|| f.result()) {
            None => None,
            Some(Value::Int(n)) if n > 0 => Some(n),
            Some(_) => return error("`turns` must be more than 0"),
        };
        let Value::Context(parts) = f.result() else {
            return error("`think` needs a `Context`");
        };
        let mut question = Question {
            answer: ask.answer.clone(),
            turns,
            ..Question::default()
        };
        self.add(f, &mut question, parts)?;
        let all = self.program.agent(who.kind).map_or(&[][..], |a| &a.tools);
        let (served, own): (Vec<_>, Vec<_>) = ask.tools.iter().partition(|n| n.contains('.'));
        question.hidden = self.hidden(&who, &served)?;
        question.served = served.into_iter().cloned().collect();
        for name in own {
            let of_case = match f.flow_id() {
                Some(flow) => self
                    .desk
                    .case_tool(self.program, who.kind, (flow, name))?
                    .map(|(tool, _)| tool),
                None => None,
            };
            let Some(tool) = of_case.or_else(|| all.iter().find(|t| t.name == *name)) else {
                return error(format!("The program is damaged: unknown tool `{name}`"));
            };
            if !gate::hides(self.desk, self.newest, who.agent, who.kind, name)? {
                question.tools.push(ToolInfo {
                    name: name.clone(),
                    what: tool.what.clone(),
                    inputs: Shape::of_inputs(&tool.inputs, self.program).schema(),
                    loose: false,
                });
            }
        }
        if let Some(m) = self.looped(f)? {
            let moves = self.desk.offer(&m, true)?;
            if !moves.is_empty() || !self.desk.questions_for(&m)?.is_empty() {
                let keeper = self.secret_keeper().unwrap_or(-m.event);
                question.offer(moves, self.desk.open_now(&m, keeper)?);
            }
        }
        if ask.stream {
            f.push(Value::Stream(Box::new(question)));
            return Ok(None);
        }
        self.ask(&question).map(Some)
    }

    /// The message, if this code is a `reply` itself and not a tool that it runs. Only there
    /// the AI can make moves.
    fn looped(&self, f: &Frame) -> Res<Option<Message>> {
        let who = self.who()?;
        let (Some(work), Some(event), true) = (who.work, who.event, f.callers.is_empty()) else {
            return Ok(None);
        };
        let (is_on, place): (bool, usize) = self
            .desk
            .tx
            .prepare_cached("SELECT is_on, place FROM karta_work WHERE id = ?1")?
            .query_row([work], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let ons = self.program.agent(who.kind).map_or(&[][..], |a| &a.ons);
        match ons.get(place) {
            Some(on) if is_on && on.reply => Ok(self.desk.message(event, who.agent)?),
            _ => Ok(None),
        }
    }

    /// The tools of these servers that a rule forbids whatever their inputs are. Only a rule
    /// that names one can do that.
    fn hidden(&self, who: &Who, served: &[&String]) -> Res<Vec<String>> {
        if served.is_empty() {
            return Ok(Vec::new());
        }
        let own = self.newest.agent(who.kind).map_or(&[][..], |a| &a.rules);
        let mut names: Vec<&String> = own
            .iter()
            .chain(&self.newest.forbids)
            .map(|r| &r.action)
            .collect();
        names.retain(|n| n.contains('.'));
        names.sort_unstable();
        names.dedup();
        let mut hidden = Vec::new();
        for name in names {
            if gate::hides(self.desk, self.newest, who.agent, who.kind, name)? {
                hidden.push(name.clone());
            }
        }
        Ok(hidden)
    }

    /// Asks for an answer that is on its way to a person. They see it being written only if
    /// the rules let this agent send to them whatever the text is.
    pub(super) fn ask_live(&mut self, action: &str, to: &Value, q: &Question) -> Res<i64> {
        let who = self.who()?;
        let mut question = q.clone();
        if let Value::Person(name) = to
            && !gate::reads(self.newest, who.kind, action, 1)
        {
            let inputs = [
                ("to".into(), to.clone()),
                ("text".into(), Value::Text(String::new())),
            ];
            let why = gate::check(
                self.desk,
                self.newest,
                who.agent,
                who.kind,
                action,
                &inputs,
                None,
            )?;
            // An agent waits for the whole answer.
            let shown = why.is_none() && !self.desk.is_agent(name);
            // A text that comes with moves waits until they are made.
            let shown = shown && question.moves.is_empty();
            question.live = shown.then(|| name.clone());
        }
        let think = self.ask(&question)?;
        if !question.moves.is_empty() {
            self.desk
                .tx
                .prepare_cached("UPDATE karta_events SET think = ?2 WHERE seq = ?1")?
                .execute(params![who.event, think])?;
        }
        Ok(think)
    }

    /// The chat with the person whose message started this work.
    pub(super) fn chat(&mut self, f: &Frame) -> Res<Value> {
        let who = self.who()?;
        let message = f.now.local(FIRST_SLOT);
        let Some(Value::Person(person)) = message.field("from") else {
            return error("There is no message to answer here");
        };
        let of = History {
            agent: who.agent,
            person,
            event: who.event.unwrap_or(i64::MAX),
            last: self.desk.settings.of(who.kind).chat_context,
            keeper: self.secret_keeper(),
        };
        let text = ai::history(self.desk, &of)?;
        self.spend(text.len() / 16)?;
        let mut all = Vec::new();
        if !text.is_empty() {
            all.push(Value::Text(format!(
                "The chat before this message:\n{text}"
            )));
        }
        // The moves of a `reply` come with a note of their own.
        if self.looped(f)?.is_none_or(|m| m.is_told) {
            all.extend(self.still_open(f, person)?);
        }
        Ok(Value::Context(all))
    }

    pub(super) fn file(&mut self, path: &str, image: bool) -> Res<Value> {
        match ai::read_file(self.desk.settings, path, image) {
            Ok(file) => self.take(file),
            Err(why) => error(why),
        }
    }

    /// Saves a file. The code of an action has no database, so there its hands hold it.
    pub(super) fn take(&mut self, file: Attached) -> Res<Value> {
        match &mut self.outside {
            Some(hands) => hands.hold(file).map(Value::File).or_else(error),
            None => Ok(Value::File(ai::keep(self.desk.tx, file)?)),
        }
    }
}

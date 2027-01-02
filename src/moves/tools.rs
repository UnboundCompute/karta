//! Which tools are there because of an open case. Only the case in use and those around it
//! show theirs, each while it stands where the program says.

use super::{Does, Move, Open, moves};
use crate::program::Program;
use crate::store::EngineError;
use crate::work::{Desk, Flow};

type Res<T> = Result<T, EngineError>;

impl Desk<'_> {
    /// The open case that gives this tool to the AI now, if there is one. `from` is the case
    /// in use.
    pub(super) fn tool_from(&self, one: &Move, from: &Flow) -> Res<Option<i64>> {
        let around = self.and_around(from.id)?;
        for (i, flow) in around.iter().enumerate() {
            if flow.state == "open"
                && one.open.iter().any(|o| is_at(o, flow))
                && self.has_needs(one, &around[i..])?
            {
                return Ok(Some(flow.id));
            }
        }
        Ok(None)
    }

    /// Is a tool that was offered for this case still there.
    pub(crate) fn still_open(
        &self,
        program: &Program,
        kind: &str,
        (flow, tool): (i64, &str),
    ) -> Res<bool> {
        let Some(flow) = self.flow(flow)? else {
            return Ok(false);
        };
        for one in moves(program, kind) {
            if one.name == tool
                && matches!(one.does, Does::Tool { .. })
                && self.tool_from(&one, &flow)? == Some(flow.id)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A case, and those around it from the inside out.
    fn and_around(&self, flow: i64) -> Res<Vec<Flow>> {
        let mut all = Vec::new();
        let mut next = Some(flow);
        while let Some(id) = next {
            all.extend(self.flow(id)?);
            next = self.outer_of(id)?;
        }
        Ok(all)
    }

    fn has_needs(&self, one: &Move, around: &[Flow]) -> Res<bool> {
        for need in &one.needs {
            let Some(flow) = around.iter().find(|f| f.name == need.case) else {
                return Ok(false);
            };
            if self.kept(flow.id, &need.step, "value", 0)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn is_at(open: &Open, flow: &Flow) -> bool {
    match open {
        Open::Always | Open::On(_) => false,
        Open::Case(case) => flow.name == *case,
        Open::Outside(case) => flow.name == *case && flow.step.is_empty(),
        Open::Step { case, step } => flow.name == *case && flow.step == *step,
    }
}

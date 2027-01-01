//! Tools of MCP servers, for the AI.
//!
//! What a server has is known only when it is asked, so the list is made for each AI call,
//! on the thread of that call. A tool that the AI picks runs as the action that it is in the
//! language: with its rules, saved before it is sent, and never sent twice.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value as Json, json};

use crate::adapters::{ModelRequest, ModelResult, Round, Thought, ToolInfo};
use crate::outside::json::fits;
use crate::outside::mcp::Servers;
use crate::program::Program;
use crate::value::Value;

/// Services take no longer names.
const LONGEST: usize = 64;

/// What `tools [...]` names: `Files.` for all tools of a server, `Files.read` for one. The
/// AI gets those that no rule forbids whatever the inputs are.
pub fn offered(asked: &[String], hidden: &[String], tool: &str) -> bool {
    let named = |a: &String| a == tool || (a.ends_with('.') && tool.starts_with(a.as_str()));
    asked.iter().any(named) && !hidden.iter().any(|h| h == tool)
}

/// `Files.read` as services take it. No name of the language has a hyphen, so it can not be
/// taken for a tool of the program.
fn shown(tool: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let name = tool.chars().map(|c| if plain(c) { c } else { '-' });
    name.take(LONGEST).collect()
}

/// The tools of the servers for one AI call.
#[derive(Default)]
pub struct Served {
    /// The name that the AI sees, and the one in the program.
    names: Vec<(String, String)>,
}

impl Served {
    /// Asks the servers, and adds their tools to the request.
    pub fn add(
        request: &mut ModelRequest,
        asked: &[String],
        hidden: &[String],
        (servers, program): (&Servers, &Arc<Program>),
        within: Duration,
    ) -> Result<Served, String> {
        let mut all = Served::default();
        let mut of: Vec<&str> = asked.iter().filter_map(|a| a.split('.').next()).collect();
        of.sort_unstable();
        of.dedup();
        for server in of {
            let tools = servers
                .tools(program, server, within)
                .map_err(|why| format!("The tools of `{server}` cannot be listed: {why}"))?;
            for t in tools {
                let name = format!("{server}.{}", t.name);
                if !offered(asked, hidden, &name) {
                    continue;
                }
                let seen = all.free(shown(&name));
                request.tools.push(ToolInfo {
                    name: seen.clone(),
                    what: t.description,
                    inputs: object(t.input),
                    loose: true,
                });
                all.names.push((seen, name));
            }
        }
        for a in asked.iter().filter(|a| !a.ends_with('.')) {
            let found = all.names.iter().any(|(_, n)| n == a);
            if !found && !hidden.contains(a) {
                return Err(format!("The server has no tool called `{a}`"));
            }
        }
        for round in &mut request.rounds {
            if let Round::Calls(c) = round {
                for call in c.calls.iter_mut().filter(|c| c.name.contains('.')) {
                    let seen = all.names.iter().find(|(_, n)| *n == call.name);
                    call.name = seen.map_or_else(|| shown(&call.name), |(s, _)| s.clone());
                }
            }
        }
        Ok(all)
    }

    /// Two tools can look the same once their names are cut or cleaned.
    fn free(&self, name: String) -> String {
        let taken = |n: &str| self.names.iter().any(|(s, _)| s == n);
        let mut free = name.clone();
        let mut n = 2;
        while taken(&free) {
            let end = format!("-{n}");
            free = name.chars().take(LONGEST - end.len()).collect::<String>() + &end;
            n += 1;
        }
        free
    }

    /// Gives the calls of the AI the names that the program knows.
    pub fn name(&self, thought: &mut Thought) {
        if let ModelResult::Calls(calls) = &mut thought.result {
            for call in &mut calls.calls {
                if let Some((_, name)) = self.names.iter().find(|(s, _)| *s == call.name) {
                    call.name.clone_from(name);
                }
            }
        }
    }
}

/// Services refuse a schema that is not one of an object.
fn object(mut schema: Json) -> Json {
    match schema.as_object_mut() {
        Some(fields) => {
            fields.entry("type").or_insert_with(|| "object".into());
            fields.entry("properties").or_insert_with(|| json!({}));
            schema
        }
        None => json!({ "type": "object", "properties": {} }),
    }
}

/// The inputs that the AI wrote, as JSON like those that a program gives to a server.
pub fn inputs(given: Json) -> Result<Vec<(String, Value)>, String> {
    match given {
        Json::Object(_) if !fits(&given) => Err("The inputs have too many levels".into()),
        Json::Object(fields) => {
            let set = fields.into_iter().filter(|(_, v)| !v.is_null());
            Ok(set.map(|(n, v)| (n, Value::Json(v))).collect())
        }
        Json::Null => Ok(Vec::new()),
        _ => Err("The inputs must be an object".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_or_one_tool_is_offered() {
        let asked = ["Files.".to_string(), "Web.get".into()];
        let hidden = ["Files.delete".to_string()];
        for (tool, want) in [
            ("Files.read", true),
            ("Files.delete", false),
            ("Web.get", true),
            ("Web.post", false),
            ("Filesystem.read", false),
        ] {
            assert_eq!(offered(&asked, &hidden, tool), want, "{tool}");
        }
    }

    #[test]
    fn names_that_look_the_same_stay_apart() {
        let mut all = Served::default();
        for (tool, seen) in [("S.a/b", "S-a-b"), ("S.a.b", "S-a-b-2")] {
            let free = all.free(shown(tool));
            assert_eq!(free, seen);
            all.names.push((free, tool.into()));
        }
    }

    #[test]
    fn an_input_of_null_is_left_out() {
        let all = inputs(json!({ "path": "a", "n": 2, "deep": { "x": 1 }, "no": null }));
        let want = vec![
            ("deep".to_string(), Value::Json(json!({ "x": 1 }))),
            ("n".into(), Value::Json(json!(2))),
            ("path".into(), Value::Json(json!("a"))),
        ];
        let mut all = all.unwrap();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(all, want);
        assert!(inputs(json!([1])).is_err());
    }
}

//! Answers the page: its files, and what it asks or changes.

use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use super::request::Request;
use super::{Site, hex};
use crate::adapters::{Attached, lock};
use crate::store::EngineError;
use crate::webchat::{MOST_FILES, No};

const PAGE: &str = include_str!("index.html");
const STYLE: &str = include_str!("app.css");
const SCRIPT: &str = include_str!("app.js");
const FLOWS: &str = include_str!("flows.js");
const FILES: &str = include_str!("files.js");
const ICON: &str = include_str!("icon.svg");

const REPORTS: i64 = 50;

pub(super) struct Answer {
    pub(super) status: u16,
    pub(super) kind: &'static str,
    pub(super) body: String,
}

pub(super) fn refuse(status: u16, why: impl Into<String>) -> Answer {
    Answer {
        status,
        kind: "application/json",
        body: json!({ "error": why.into() }).to_string(),
    }
}

fn data(body: &Json) -> Answer {
    Answer {
        status: 200,
        kind: "application/json",
        body: body.to_string(),
    }
}

impl From<No> for Answer {
    fn from(no: No) -> Answer {
        match no {
            No::Wrong(why) => refuse(400, why),
            No::Clash(why) => refuse(409, why),
            No::Broken(e) => e.into(),
        }
    }
}

impl From<EngineError> for Answer {
    fn from(e: EngineError) -> Answer {
        refuse(500, e.to_string())
    }
}

/// The files of a message: a list of `{"name": ..., "data": base64}`.
fn files(sent: &Json) -> Result<Vec<Attached>, Answer> {
    let wrong = || refuse(400, "The files of the message cannot be read");
    let sent = match sent {
        Json::Null => return Ok(Vec::new()),
        sent => sent.as_array().ok_or_else(wrong)?,
    };
    if sent.len() > MOST_FILES {
        let why = format!("A message can have at most {MOST_FILES} files");
        return Err(refuse(400, why));
    }
    let one = |f: &Json| {
        let (name, data) = (f["name"].as_str(), f["data"].as_str());
        let (name, data) = name.zip(data).ok_or_else(wrong)?;
        crate::ai::decoded(name, data, false).map_err(|why| refuse(400, why))
    };
    sent.iter().map(one).collect()
}

impl Site {
    pub(super) fn answer(&self, r: &Request) -> Result<Answer, Answer> {
        let host = r.header("host")?.unwrap_or_default().to_ascii_lowercase();
        if !self.hosts.contains(&host) {
            return Err(refuse(403, "Wrong host"));
        }
        let origin = r.header("origin")?;
        if origin.is_some_and(|o| o != format!("http://{host}"))
            || (r.method != "GET" && origin.is_none())
        {
            return Err(refuse(403, "Wrong origin"));
        }
        let is_get = r.method == "GET";
        if !r.path.starts_with("/api/") {
            let (kind, body) = match r.path.as_str() {
                "/" => ("text/html", PAGE.replace("{{token}}", &self.token)),
                "/app.css" => ("text/css", STYLE.into()),
                "/app.js" => ("text/javascript", SCRIPT.into()),
                "/flows.js" => ("text/javascript", FLOWS.into()),
                "/files.js" => ("text/javascript", FILES.into()),
                "/icon.svg" => ("image/svg+xml", ICON.into()),
                _ => return Err(refuse(404, "There is nothing here")),
            };
            if !is_get {
                return Err(refuse(405, "This can only be read"));
            }
            return Ok(Answer {
                status: 200,
                kind,
                body,
            });
        }
        if !self.knows(r) {
            return Err(refuse(403, "Wrong token"));
        }
        match (is_get, r.path.as_str()) {
            (true, "/api/state") => self.state(r),
            (true, "/api/messages") => {
                let person = r.number("person").ok_or_else(|| refuse(400, "Whose?"))?;
                let before = r.number("before").unwrap_or(i64::MAX);
                Ok(data(&json!(self.chat.before(person, before)?)))
            }
            (false, "/api/send" | "/api/people" | "/api/seen" | "/api/flow")
                if r.method == "POST" =>
            {
                self.change(r)
            }
            (
                _,
                "/api/state" | "/api/messages" | "/api/send" | "/api/people" | "/api/seen"
                | "/api/flow",
            ) => Err(refuse(405, "Wrong method")),
            _ => Err(refuse(404, "There is nothing here")),
        }
    }

    /// Does this come from our own page?
    pub(super) fn knows(&self, r: &Request) -> bool {
        let token = r.header("x-karta-token").ok().flatten();
        let token = token.unwrap_or_default().as_bytes();
        // Takes the same time wherever the first difference is.
        aws_lc_rs::constant_time::verify_slices_are_equal(token, self.token.as_bytes()).is_ok()
    }

    fn change(&self, r: &Request) -> Result<Answer, Answer> {
        if r.header("content-type")? != Some("application/json") {
            return Err(refuse(415, "This must be JSON"));
        }
        if self.chat.is_closed() {
            return Err(refuse(503, "karta is stopping"));
        }
        let body: Json =
            serde_json::from_slice(&r.body).map_err(|_| refuse(400, "This is not JSON"))?;
        let wrong = || refuse(400, "Something is missing in the request");
        let text = |name: &str| body[name].as_str().ok_or_else(wrong);
        let number = |name: &str| body[name].as_i64().ok_or_else(wrong);
        let result = match r.path.as_str() {
            "/api/send" => {
                let (person, client) = (number("person")?, text("client")?);
                let about = match &body["about"] {
                    Json::Null => None,
                    _ => Some(number("about")?),
                };
                let files = files(&body["files"])?;
                let seq = self
                    .chat
                    .reply(person, client, text("text")?, about, files)?;
                json!({ "seq": seq })
            }
            "/api/flow" => {
                self.change_flow(number("person")?, number("flow")?, text("change")?)?;
                json!({})
            }
            "/api/people" => json!({ "id": self.chat.add_person(text("name")?)? }),
            _ => {
                self.chat.seen(number("person")?, number("upto")?)?;
                json!({})
            }
        };
        Ok(data(&result))
    }

    /// What the page asks for again and again. `rev` is a fingerprint of everything but the
    /// messages, which is left out if the page has it. Of the open chat only messages after
    /// the last one it has are sent. Asking is simpler than keeping a stream open for each
    /// page, and after a lost connection or a restart the next answer is right by itself.
    fn state(&self, r: &Request) -> Result<Answer, Answer> {
        let thinking = self.thinking()?;
        let (mut live, mut open) = (None, None);
        let all = self.chat.people()?;
        let people: Vec<Json> = all
            .iter()
            .map(|p| {
                // Before the messages are read, so that no message is missed.
                if r.number("person") == Some(p.id) {
                    live = self.chat.live(&p.name);
                    open = Some(p);
                }
                let mut person = json!(p);
                person["thinking"] = thinking.contains(&p.name).into();
                person
            })
            .collect();
        let models: Vec<Json> = self
            .about
            .models
            .iter()
            .map(|(name, model)| json!({ "name": name, "model": model }))
            .collect();
        let mut state = json!({
            "file": self.about.file,
            "models": models,
            "people": people,
            "reports": self.reports()?,
        });
        let rev = hex(&Sha256::digest(state.to_string())[..8]);
        if r.query("rev") == Some(&rev) {
            state = json!({});
        }
        state["rev"] = rev.into();
        if let (Some(person), Some(after)) = (r.number("person"), r.number("after")) {
            state["new"] = json!(self.chat.after(person, after)?);
            state["live"] = json!(live);
            if let Some(p) = open {
                let about = self.flows(p.id, &p.name)?;
                (state["flows"], state["asks"]) = (json!(about.flows), json!(about.asks));
                state["lists"] = json!(about.lists);
            }
        }
        Ok(data(&state))
    }

    /// Who waits for an AI call: the sender of the event that led to it.
    fn thinking(&self) -> Result<Vec<String>, EngineError> {
        let conn = lock(&self.engine);
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT COALESCE(e.sender, a.starter) FROM karta_thinks t
             LEFT JOIN karta_work w ON w.id = t.work
             JOIN karta_agents a ON a.id = COALESCE(t.agent, w.agent)
             LEFT JOIN karta_events e ON e.seq = w.event WHERE t.state IN ('asked','tools')",
        )?;
        let names = stmt.query_map([], |r| r.get(0))?;
        Ok(names.collect::<Result<_, _>>()?)
    }

    /// The newest reports, and everything else that explains why no answer came. `note` marks
    /// what the program dealt with itself or what is normal, such as an interrupted answer.
    fn reports(&self) -> Result<Vec<Json>, EngineError> {
        let mut all: Vec<(i64, Json)> = Vec::new();
        {
            let conn = lock(&self.engine);
            // A message that no agent wants is only a log line for the engine, but for
            // somebody who waits for an answer it is the answer.
            let mut stmt = conn.prepare_cached(
                "SELECT id, at, agent, substr(text, 1, 600),
                        log AND text NOT LIKE 'Nothing took the event %'
                 FROM karta_reports ORDER BY id DESC LIMIT ?1",
            )?;
            let mut rows = stmt.query([REPORTS])?;
            while let Some(r) = rows.next()? {
                let (id, at): (i64, i64) = (r.get(0)?, r.get(1)?);
                let (agent, text): (String, String) = (r.get(2)?, r.get(3)?);
                let note: bool = r.get(4)?;
                all.push((at, json!({ "id": format!("r{id}"), "at": at, "agent": agent, "text": text, "note": note })));
            }
            let mut stmt = conn.prepare_cached(
                "SELECT seq, at, id, sender FROM karta_events WHERE stage = 'held'
                 ORDER BY seq DESC LIMIT ?1",
            )?;
            let mut rows = stmt.query([REPORTS])?;
            while let Some(r) = rows.next()? {
                let (seq, at): (i64, i64) = (r.get(0)?, r.get(1)?);
                let (id, sender): (String, String) = (r.get(2)?, r.get(3)?);
                let text = format!("No agent has taken {id} from {sender} yet");
                all.push((at, json!({ "id": format!("h{seq}"), "at": at, "agent": "", "text": text, "note": false })));
            }
        }
        for (_, report) in &mut all {
            let text = self.chat.explain(report["text"].as_str().unwrap_or(""))?;
            report["text"] = text.into();
        }
        all.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        Ok(all.into_iter().map(|(_, report)| report).collect())
    }
}

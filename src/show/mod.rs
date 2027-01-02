//! Draws a program as plain text: what comes in, who takes it, and what happens then.
//!
//! It is drawn from the parsed files, because they still have the words of the writer.

mod chosen;
mod deeds;
mod flow;
mod moves;

use std::fmt::Write;
use std::path::Path;

use crate::ast::{Agent, File, Fun, Items, RetryDecl};
use crate::diag::{Source, clean};
use crate::import::{self, Loaded};
use crate::program::HIDDEN;
use crate::project::Project;
use flow::{Flow, Node};
pub use moves::can_do;

/// The program must be known to be correct. What does not parse is missing in the drawing.
pub fn draw(source: &Source, project: &Project) -> String {
    // The same stack as for checking, as it walks the same tree.
    std::thread::scope(|s| {
        let work = || clean(&all(&import::load(source, project), project));
        let thread = std::thread::Builder::new().stack_size(crate::check::STACK);
        match thread.spawn_scoped(s, work).map(|t| t.join()) {
            Ok(Ok(text)) => text,
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(e) => format!("Out of memory: {e}"),
        }
    })
}

fn all(loaded: &Loaded, project: &Project) -> String {
    let file = &loaded.file;
    let name = Path::new(&loaded.source.name).file_name();
    let mut out = format!("{}\n", name.unwrap_or_default().to_string_lossy());
    let mut flow = Flow::new(loaded);

    let mut events = Vec::new();
    let agents = file.agents.iter().map(|a| &a.items);
    if agents
        .chain(file.parts.iter().map(|p| &p.items))
        .any(takes_messages)
    {
        events.push(Node::leaf("Message from chat"));
    }
    for h in &file.outside.hooks {
        let signed = if h.signed.is_some() { ", signed" } else { "" };
        let path = &h.path.0;
        let text = format!("{} from webhook {path}{signed}", h.name.text);
        events.push(Node::new(
            text + &flow.place(h.span.start),
            flow.block(&h.code),
        ));
    }
    section(&mut out, "Events", &events);

    let mut actions: Vec<Node> = Vec::new();
    for a in &file.outside.actions {
        let mut kids = flow.block(&a.code);
        if let RetryDecl::Check(check, _) = &a.retry {
            kids.push(Node::new("check", flow.block(check)));
        }
        if let Some(undo) = &a.undo {
            kids.push(Node::new("undo", flow.block(undo)));
        }
        actions.push(Node::new(flow.head(a.span), kids));
    }
    let servers = file.outside.servers.iter();
    actions.extend(servers.map(|s| Node::leaf(flow.head(s.span))));
    section(&mut out, "Actions", &actions);

    let rules = file.forbids.iter().map(|r| Node::leaf(flow.head(r.span)));
    section(
        &mut out,
        "Rules for the whole program",
        &rules.collect::<Vec<_>>(),
    );
    let mut shared = flow.functions("fn", file.fns.iter());
    shared.extend(flow.functions("tool", file.tools.iter().map(|t| &t.fun)));
    section(&mut out, "Shared code", &shared);
    let timers = std::mem::take(&mut flow.timers);
    section(&mut out, "Timers in shared code", &timers);

    for a in &file.agents {
        agent(&mut out, &mut flow, a, (file, project));
    }
    out
}

fn takes_messages(items: &Items) -> bool {
    let cases = items.cases.iter().map(|c| &c.pattern);
    let mut all = cases.chain(items.ons.iter().map(|o| &o.pattern));
    items.reply.is_some() || all.any(|p| p.event.text == "Message")
}

fn section(out: &mut String, title: &str, nodes: &[Node]) {
    if !nodes.is_empty() {
        let _ = writeln!(out, "\n{title}");
        flow::write(out, nodes, "  ");
    }
}

fn agent(out: &mut String, flow: &mut Flow, a: &Agent, (file, project): (&File, &Project)) {
    let model = a.model.as_ref();
    let model = model.map_or(String::new(), |m| format!(" uses model {}", m.text));
    let (key, ty) = (&a.key.0.text, &a.key.1.name.text);
    let place = flow.place(a.name.span.start);
    let title = match a.name.text == HIDDEN {
        // It holds the `every` and `whenever` that stand outside of agents.
        true => "Whole program".to_string(),
        false => format!("Agent {}({key}: {ty}){model}{place}", a.name.text),
    };
    let _ = writeln!(out, "\n{title}\n{}", "=".repeat(title.chars().count()));

    // Its own items, and then those of its parts in their order.
    let parts = a.parts.iter();
    let parts = parts.filter_map(|n| file.parts.iter().find(|p| p.name.text == n.text));
    let items: Vec<&Items> = [&a.items]
        .into_iter()
        .chain(parts.map(|p| &p.items))
        .collect();
    let all = || items.iter().copied();

    let mut who: Vec<Node> = all()
        .flat_map(|i| &i.routes)
        .map(|r| Node::leaf(flow.head(r.span)))
        .collect();
    let talks = all().any(takes_messages);
    if who.is_empty() && talks {
        who.push(Node::leaf(format!(
            "each {ty} has one, started by a message"
        )));
    }
    section(out, "Who it is for", &who);

    let told = all().flat_map(|i| &i.roles);
    let told: Vec<Node> = told.map(|r| moves::told(flow, r, project)).collect();
    section(out, "What its AI is told", &told);

    let rules = all().flat_map(|i| &i.rules);
    let rules: Vec<Node> = rules.map(|r| Node::leaf(flow.head(r.span))).collect();
    section(out, "Rules", &rules);

    for (event, takers) in takers(flow, &items) {
        section(
            out,
            &format!("When {event} arrives, in this order"),
            &takers,
        );
    }
    let mut works = Vec::new();
    let every = all().flat_map(|i| i.every.iter().map(|t| &t.work));
    for w in every.chain(all().flat_map(|i| i.whenever.iter().map(|w| &w.work))) {
        let text = flow.head(w.name.span);
        works.push(flow.work(text, w.name.span.start, &w.body, w.cleanup.as_ref()));
    }
    for w in all().flat_map(|i| &i.works) {
        let inputs: Vec<&str> = w.params.iter().map(|(n, _)| n.text.as_str()).collect();
        let text = format!("work {}({})", w.name.text, inputs.join(", "));
        works.push(flow.work(text, w.name.span.start, &w.body, w.cleanup.as_ref()));
    }
    section(out, "Work", &works);
    let tools = all().flat_map(|i| i.tools.iter().map(|t| &t.fun));
    let tools = flow.functions("tool", tools);
    section(out, "Tools for the AI", &tools);
    let fns = flow.functions("fn", all().flat_map(|i| i.fns.iter()));
    section(out, "Functions that do something", &fns);
    let timers = std::mem::take(&mut flow.timers);
    section(out, "Timers", &timers);
}

/// By event, in the order in which they are tried: cases, handlers, and `reply` at the end.
fn takers(flow: &mut Flow, items: &[&Items]) -> Vec<(String, Vec<Node>)> {
    let mut all: Vec<(String, Vec<Node>)> = Vec::new();
    let mut add = |event: &str, node: Node| match all.iter_mut().find(|(e, _)| e == event) {
        Some((_, nodes)) => nodes.push(node),
        None => all.push((event.into(), vec![node])),
    };
    for c in items.iter().flat_map(|i| &i.cases) {
        let text = flow.head(c.span);
        add(
            &c.pattern.event.text,
            flow.work(text, c.span.start, &c.body, c.cleanup.as_ref()),
        );
    }
    for o in items.iter().flat_map(|i| &i.ons) {
        let text = flow.head(o.span);
        add(
            &o.pattern.event.text,
            flow.work(text, o.span.start, &o.body, o.cleanup.as_ref()),
        );
    }
    for r in items.iter().filter_map(|i| i.reply.as_ref()) {
        let place = flow.place(r.span.start);
        let text = format!("{}: the AI answers{place}", flow.head(r.span));
        add("Message", Node::leaf(text));
    }
    all
}

impl Flow<'_> {
    /// Tools are all shown. Of functions only those that do more than work something out.
    pub(super) fn functions<'f>(
        &mut self,
        kind: &str,
        fns: impl Iterator<Item = &'f Fun>,
    ) -> Vec<Node> {
        let mut nodes = Vec::new();
        for f in fns {
            if kind == "fn" && !self.reaches(&f.name.text) {
                continue;
            }
            let inputs: Vec<&str> = f.params.iter().map(|p| p.name.text.as_str()).collect();
            let text = format!("{kind} {}({})", f.name.text, inputs.join(", "));
            nodes.push(self.home(text, f.name.span.start, &f.body));
        }
        nodes
    }
}

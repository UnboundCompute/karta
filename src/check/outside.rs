//! Declarations of what reaches other services: `action`, `event ... from webhook`, `mcp`.

use std::collections::BTreeSet;

use super::deeds::{Deed, From};
use super::words::a;
use super::{Checker, Place, Var, event_fields};
use crate::ast::{self, *};
use crate::diag::Span;
use crate::program::{Outside, *};
use crate::value::Type;

/// Names that the program declares for the outside, and where the walk stands.
#[derive(Default)]
pub(super) struct Known {
    pub deeds: Vec<(String, Deed)>,
    pub events: Vec<(String, Vec<(String, Type)>)>,
    pub servers: Vec<String>,
    pub secrets: BTreeSet<String>,
    /// What `return` must give here. With `bool` true it may also give nothing.
    pub gives: Option<(Type, bool)>,
    /// The event that the code of a webhook makes.
    pub event: Option<String>,
}

impl Checker<'_> {
    pub(super) fn event_type(&self, event: &str) -> Type {
        let fields = match self.known.events.iter().find(|(n, _)| n == event) {
            Some((_, fields)) => fields.clone(),
            None => match event_fields(event) {
                Some(fs) => fs.into_iter().map(|(n, t)| (n.into(), t)).collect(),
                None => return Type::Any,
            },
        };
        Type::Record(event.into(), fields)
    }

    fn typed(&mut self, names: &[(Name, TypeName)]) -> Vec<(String, Type)> {
        self.unique(names.iter().map(|(n, _)| n));
        names
            .iter()
            .map(|(n, t)| {
                self.free_name(n);
                (n.text.clone(), self.type_of(t))
            })
            .collect()
    }

    /// Makes all names known before any code is read, so their order does not matter.
    pub(super) fn known(&mut self, o: &ast::Outside) {
        let names = || {
            let actions = o.actions.iter().map(|a| &a.name);
            let hooks = o.hooks.iter().map(|h| &h.name);
            actions
                .chain(hooks)
                .chain(o.servers.iter().map(|s| &s.name))
        };
        self.unique(names());
        for n in names() {
            self.free_name(n);
            if !self.used.insert(n.text.clone())
                && names().filter(|m| m.text == n.text).count() == 1
            {
                self.wrong(n.span, format!("`{}` is already in use", n.text));
            }
        }
        for d in &o.actions {
            let inputs = self.typed(&d.inputs);
            let gives = d.gives.as_ref().map_or(Type::Unit, |t| self.type_of(t));
            let inputs = inputs.into_iter().map(|(n, t)| (n, t, None)).collect();
            let deed = Deed {
                inputs,
                gives,
                from: From::Program,
            };
            self.known.deeds.push((d.name.text.clone(), deed));
        }
        for h in &o.hooks {
            let fields = self.typed(&h.fields);
            self.known.events.push((h.name.text.clone(), fields));
        }
        self.known.servers = o.servers.iter().map(|s| s.name.text.clone()).collect();
    }

    pub(super) fn outside(&mut self, o: &ast::Outside) -> Outside {
        let mut out = Outside {
            actions: o.actions.iter().map(|a| self.action_def(a)).collect(),
            hooks: o.hooks.iter().map(|h| self.hook(h)).collect(),
            servers: o.servers.iter().map(|s| self.server(s)).collect(),
            secrets: Vec::new(),
        };
        for (i, h) in o.hooks.iter().enumerate() {
            if o.hooks[..i].iter().any(|g| g.path.0 == h.path.0) {
                self.wrong(h.path.1, "Another event already comes from this path");
            }
        }
        out.secrets = std::mem::take(&mut self.known.secrets)
            .into_iter()
            .collect();
        out
    }

    /// One piece of code that runs outside a turn. `names` are given to it in this order.
    fn piece(
        &mut self,
        b: &Block,
        fixed: Vec<(&str, usize, Type)>,
        names: &[(Name, Type)],
        gives: (Type, bool),
        end: Span,
    ) -> Code {
        self.begin(Place::Outside);
        if let Some(base) = self.scopes.first_mut() {
            base.extend(fixed.into_iter().map(|(name, slot, ty)| Var {
                name: name.into(),
                slot,
                ty,
                mutable: false,
            }));
        }
        for (n, t) in names {
            self.declare(n, t.clone(), false);
        }
        let must = gives.0 != Type::Unit && !gives.1;
        let what = a(&gives.0);
        self.known.gives = Some(gives);
        let left = self.block(b);
        self.known.gives = None;
        if must && !left {
            self.wrong_hint(
                end,
                "This code can end without giving its result",
                format!("End it with `return` and {what}, or with `fail \"why\"`"),
            );
        }
        self.op(Op::Return);
        self.finish()
    }

    fn action_def(&mut self, d: &ActionDecl) -> ActionDef {
        let deed = self.known.deeds.iter().find(|(n, _)| *n == d.name.text);
        let (types, gives) = deed.map_or((Vec::new(), Type::Any), |(_, d)| {
            let types = d.inputs.iter().map(|(_, t, _)| t.clone());
            (types.collect(), d.gives.clone())
        });
        let names = d.inputs.iter().map(|(n, _)| n.clone());
        let inputs: Vec<(Name, Type)> = names.zip(types).collect();
        let key = || ("key", KEY_SLOT, Type::Text);
        let end = d.name.span;
        if d.within == Some(0) {
            self.wrong(
                d.span,
                "An action needs some time. `within` must be more than 0",
            );
        }
        let code = self.piece(&d.code, vec![key()], &inputs, (gives.clone(), false), end);
        let retry = match &d.retry {
            RetryDecl::Never => Retry::Never,
            RetryDecl::Repeatable => Retry::Repeatable,
            RetryDecl::Keyed => Retry::Keyed,
            RetryDecl::Check(b, at) => {
                // Without a result, the check says true or false. With one, it gives the
                // result of the action if it happened, and ends without one if not.
                let wanted = match &gives {
                    Type::Unit => (Type::Bool, false),
                    t => (t.clone(), true),
                };
                Retry::Check(self.piece(b, vec![key()], &inputs, wanted, *at))
            }
        };
        let undo = d.undo.as_ref().map(|b| {
            let mut fixed = vec![key()];
            if gives != Type::Unit {
                fixed.push(("result", START_SLOT, gives.clone()));
            }
            self.piece(b, fixed, &inputs, (Type::Unit, false), end)
        });
        ActionDef {
            name: d.name.text.clone(),
            inputs: inputs.into_iter().map(|(n, t)| (n.text, t)).collect(),
            gives,
            within: d.within.unwrap_or(WITHIN),
            retry,
            code,
            undo,
        }
    }

    fn hook(&mut self, h: &HookDecl) -> HookDef {
        let (path, at) = &h.path;
        let plain = |c: char| c.is_ascii_alphanumeric() || "/-_.~".contains(c);
        if !path.starts_with('/') || path.len() < 2 || !path.chars().all(plain) {
            self.wrong_hint(
                *at,
                "This cannot be the path of a webhook",
                "Write something like `\"/paid\"`, with letters, digits, `-`, `_`, `.` and `/`",
            );
        } else if crate::web::is_taken(path) {
            self.wrong_hint(*at, "The chat page uses this path", "Choose another one");
        }
        let signed = h.signed.as_ref().and_then(|(header, key)| {
            let name = match &key.kind {
                ExprKind::Call(f, args) if matches!(&f.kind, ExprKind::Name(n) if n == "secret") => {
                    self.secret_name(key.span, args)
                }
                _ => {
                    self.wrong_hint(
                        key.span,
                        "The key of a signature must be a secret",
                        "Write `hmac(\"X-Signature\", secret(\"HOOK_KEY\"))`",
                    );
                    None
                }
            };
            name.map(|key| Signed {
                header: header.clone(),
                key,
            })
        });
        let event = h.name.text.clone();
        self.known.event = Some(event.clone());
        let ty = self.event_type(&event);
        let given = ["body", "headers"].map(|n| Name {
            text: n.into(),
            span: h.name.span,
        });
        let [body, headers] = given;
        let names = [(body, Type::Json), (headers, super::reach::headers())];
        let code = self.piece(&h.code, Vec::new(), &names, (ty.clone(), true), h.name.span);
        self.known.event = None;
        let fields = match ty {
            Type::Record(_, fields) => fields,
            _ => Vec::new(),
        };
        HookDef {
            event,
            fields,
            path: path.clone(),
            signed,
            code,
        }
    }

    fn server(&mut self, s: &ServerDecl) -> ServerDef {
        let mut def = ServerDef {
            name: s.name.text.clone(),
            place: String::new(),
            headers: None,
            env: None,
        };
        let mut found = false;
        for arg in &s.args {
            let Some(n) = &arg.name else {
                match &arg.value.kind {
                    ExprKind::Text(ps) if !found => match ps.as_slice() {
                        [Part::Plain(t)] if !t.trim().is_empty() => {
                            def.place = t.trim().into();
                            found = true;
                            continue;
                        }
                        _ => {}
                    },
                    _ => {}
                }
                self.wrong_hint(
                    arg.value.span,
                    "`mcp` takes one command or address, written out in full",
                    "Write `mcp(\"npx some-server\")` or `mcp(\"https://host/mcp\")`",
                );
                found = true;
                continue;
            };
            let of = match n.text.as_str() {
                "headers" => &mut def.headers,
                "env" => &mut def.env,
                other => {
                    self.wrong(n.span, format!("`mcp` has no input called `{other}`"));
                    continue;
                }
            };
            self.begin(Place::Outside);
            self.names_and_values(&arg.value, &format!("`{}`", n.text));
            *of = Some(self.finish());
        }
        if !found {
            self.wrong(s.span, "`mcp` needs a command or an address");
        }
        let wrong = if def.is_url() { &def.env } else { &def.headers };
        if wrong.is_some() {
            self.wrong(
                s.span,
                "`headers` is for an address, and `env` for a command",
            );
        }
        def
    }
}

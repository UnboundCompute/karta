//! How a webhook is signed: `hmac("Header", secret("KEY"), form: "t={time},v1={sign}")`.

use super::Checker;
use crate::ast::*;
use crate::diag::Span;
use crate::program::{Bit, SignPart, Signed};

const FORM: &str = "Write `form: \"t={time},v1={sign}\"`, for example";
const OVER: &str = "Write `over: \"{time}.{body}\"`, for example";

impl Checker<'_> {
    pub(super) fn signed(&mut self, s: &SignedDecl) -> Option<Signed> {
        let key = match &s.key.kind {
            ExprKind::Call(f, args) if matches!(&f.kind, ExprKind::Name(n) if n == "secret") => {
                self.secret_name(s.key.span, args)
            }
            _ => {
                self.wrong_hint(
                    s.key.span,
                    "The key of a signature must be a secret",
                    "Write `hmac(\"X-Signature\", secret(\"HOOK_KEY\"))`",
                );
                None
            }
        };
        let form = match &s.form {
            Some(e) => {
                let bits = self.bits(e, &["time", "sign"], FORM)?;
                self.sign_parts(e.span, bits)?
            }
            None => Vec::new(),
        };
        let timed = s.time.is_some() || form.iter().any(|p| p.time);
        let over = match &s.over {
            Some(e) => {
                let bits = self.bits(e, &["time", "body"], OVER)?;
                if !bits.contains(&Bit::Body) {
                    self.wrong_hint(e.span, "The signature must cover the `{body}`", OVER);
                }
                if bits.contains(&Bit::Time) && !timed {
                    self.untimed(e.span);
                }
                bits
            }
            None if timed => vec![Bit::Time, Bit::Text(".".into()), Bit::Body],
            None => vec![Bit::Body],
        };
        if s.within.is_some() && !timed {
            self.untimed(s.span);
        } else if s.within.is_some() && !over.contains(&Bit::Time) {
            self.wrong_hint(
                s.span,
                "`within` means nothing here, because the signature does not cover the time",
                OVER,
            );
        }
        Some(Signed {
            header: s.header.clone(),
            key: key?,
            form,
            over,
            time: s.time.clone(),
            within: s.within,
        })
    }

    fn untimed(&mut self, span: Span) {
        self.wrong_hint(
            span,
            "It is not said where the time stands",
            "Write `{time}` into `form`, or the name of its header: `time: \"X-Time\"`",
        );
    }

    /// A text with names in braces, which stand for parts of the request.
    fn bits(&mut self, e: &Expr, known: &[&str], hint: &str) -> Option<Vec<Bit>> {
        let names: Vec<String> = known.iter().map(|n| format!("`{{{n}}}`")).collect();
        let why = format!("This must be a text with {}", names.join(" and "));
        let ExprKind::Text(pieces) = &e.kind else {
            self.wrong_hint(e.span, why, hint);
            return None;
        };
        let mut bits = Vec::new();
        for piece in pieces {
            bits.push(match piece {
                Piece::Plain(t) => Bit::Text(t.clone()),
                Piece::Value(v) => match &v.kind {
                    ExprKind::Name(n) if known.contains(&n.as_str()) => match n.as_str() {
                        "time" => Bit::Time,
                        "sign" => Bit::Sign,
                        _ => Bit::Body,
                    },
                    _ => {
                        self.wrong_hint(v.span, why, hint);
                        return None;
                    }
                },
            });
        }
        Some(bits)
    }

    /// The parts between the commas, each with the time or the signature in it.
    fn sign_parts(&mut self, span: Span, bits: Vec<Bit>) -> Option<Vec<SignPart>> {
        let mut parts = Vec::new();
        let (mut before, mut open) = (String::new(), None::<SignPart>);
        for bit in bits {
            let time = bit == Bit::Time;
            let Bit::Text(text) = bit else {
                if open.is_some() {
                    self.wrong_hint(span, "Two values need a comma between them", FORM);
                    return None;
                }
                open = Some(SignPart {
                    before: std::mem::take(&mut before),
                    after: String::new(),
                    time,
                });
                continue;
            };
            for (i, text) in text.split(',').enumerate() {
                if i > 0 {
                    parts.extend(open.take());
                    before.clear();
                }
                match &mut open {
                    Some(part) => part.after.push_str(text.trim()),
                    None => before.push_str(text.trim()),
                }
            }
        }
        parts.extend(open);
        let times = parts.iter().filter(|p| p.time).count();
        if parts.len() != times + 1 || times > 1 {
            let why = "`form` needs one `{sign}`, and at most one `{time}`";
            self.wrong_hint(span, why, FORM);
            return None;
        }
        Some(parts)
    }
}

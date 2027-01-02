//! One question over HTTP: a JSON body out, a JSON body back, inside one time limit.
//!
//! What goes wrong is told in our own words. Nothing a server wrote is repeated, because it
//! may hold the key that was sent to it.

use crate::trust::{self, Trust};
use serde_json::Value as Json;
use std::hash::{BuildHasher, RandomState};
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};
use ureq::http::{HeaderValue, Uri};
use ureq::{Agent, Error, Timeout};

const CONNECT_WITHIN: Duration = Duration::from_secs(10);
const TRIES: u32 = 4;
/// Far more than the longest answer of any model.
const MAX_BODY: u64 = 16 << 20;
const MAX_ERROR_BODY: u64 = 64 << 10;

const TOO_LONG: &str = "The AI service took too long";

pub struct Http {
    agent: Agent,
    url: Uri,
    headers: Vec<(&'static str, HeaderValue)>,
    within: Duration,
    /// How often one call is made before it has failed.
    pub(crate) tries: u32,
}

/// Why one try failed, and whether another may help.
pub(crate) struct Failure {
    pub(crate) why: String,
    pub(crate) again: bool,
    /// How long the server asked to be left alone.
    pub(crate) after: Option<Duration>,
}

impl Failure {
    pub(crate) fn last(why: impl Into<String>) -> Failure {
        Failure {
            why: why.into(),
            again: false,
            after: None,
        }
    }
}

impl Http {
    pub fn new(url: Uri, headers: Vec<(&'static str, HeaderValue)>, within: Duration) -> Http {
        let agent = agent(&url, &Trust::default());
        Http {
            agent,
            url,
            headers,
            within,
            tries: TRIES,
        }
    }

    /// Trusts these authorities too.
    pub(crate) fn trust(&mut self, trust: &Trust) {
        self.agent = agent(&self.url, trust);
    }

    /// Gives the body of a good reply.
    pub fn ask(&self, body: &Json) -> Result<Vec<u8>, String> {
        self.ask_with(body, &mut |reader| {
            let mut all = Vec::new();
            reader.read_to_end(&mut all).map_err(lost)?;
            Ok(all)
        })
    }

    /// Gives a good reply to `read`, as it comes in. A lost connection is tried again too,
    /// although the service may have done the work already: asking twice costs more, and
    /// changes nothing. So `read` may be called several times, each time from the start.
    pub(crate) fn ask_with<T>(
        &self,
        body: &Json,
        read: &mut dyn FnMut(&mut dyn BufRead) -> Result<T, Failure>,
    ) -> Result<T, String> {
        let body = body.to_string();
        let end = Instant::now() + self.within;
        let mut tries = 0;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(TOO_LONG.into());
            }
            let failure = match self.once(body.as_bytes(), left, read) {
                Ok(body) => return Ok(body),
                Err(f) => f,
            };
            tries += 1;
            if !failure.again || tries >= self.tries {
                return Err(failure.why);
            }
            let wait = backoff(tries).max(failure.after.unwrap_or_default());
            if wait >= end.saturating_duration_since(Instant::now()) {
                return Err(failure.why);
            }
            std::thread::sleep(wait);
        }
    }

    fn once<T>(
        &self,
        body: &[u8],
        left: Duration,
        read: &mut dyn FnMut(&mut dyn BufRead) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let mut request = self
            .agent
            .post(self.url.clone())
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        for (name, value) in &self.headers {
            request = request.header(*name, value.clone());
        }
        let mut reply = request
            .config()
            .timeout_global(Some(left))
            .build()
            .send(body)
            .map_err(|e| explain(&e))?;
        let status = reply.status().as_u16();
        if status == 200 {
            let body = reply.body_mut().with_config().limit(MAX_BODY).reader();
            return read(&mut BufReader::new(body));
        }
        let after = reply.headers().get("retry-after");
        // It may also be a date. Then the usual wait has to do.
        let after = after.and_then(|v| v.to_str().ok()?.trim().parse().ok());
        let body = reply
            .body_mut()
            .with_config()
            .limit(MAX_ERROR_BODY)
            .read_to_vec();
        let kind = body.ok().and_then(|b| error_kind(&b));
        // Waiting does not help when the money is used up.
        let spent = matches!(
            kind,
            Some(
                "insufficient_quota"
                    | "enforced_spend_limit_reached"
                    | "credit_balance_exhausted"
                    | "organization_spend_limit_exceeded"
                    | "project_spend_limit_exceeded"
                    | "api_key_spend_limit_exceeded"
                    | "organization_usage_limit_exceeded"
            )
        );
        let mut why = format!("The AI service answered with error {status}");
        if let Some(kind) = kind {
            why += &format!(" ({kind})");
        }
        why += match status {
            300..=399 => ": it points to another address, which is not followed",
            401 | 403 => ": check the key and what it may use",
            404 => ": check the address and the name of the model",
            _ => "",
        };
        Err(Failure {
            why,
            again: !spent && (status == 429 || status >= 500),
            after: after.map(Duration::from_secs),
        })
    }
}

fn agent(url: &Uri, trust: &Trust) -> Agent {
    let config = Agent::config_builder()
        .http_status_as_error(false)
        // A redirect could carry the key and the messages to another host.
        .max_redirects(0)
        .max_redirects_will_error(false)
        // A proxy named in the environment would see what is meant to stay on this machine.
        .proxy(None)
        .tls_config(trust.tls())
        .https_only(url.scheme_str() == Some("https"))
        .timeout_connect(Some(CONNECT_WITHIN))
        .user_agent("karta")
        .build();
    config.into()
}

/// Why reading stopped in the middle.
pub(crate) fn lost(e: std::io::Error) -> Failure {
    explain(&e.into())
}

fn explain(e: &Error) -> Failure {
    let again = |why: &str| Failure {
        why: why.into(),
        again: true,
        after: None,
    };
    if let Some(why) = trust::refused(e) {
        return Failure::last(format!("The certificate of the AI service {why}"));
    }
    match e {
        Error::Timeout(Timeout::Connect | Timeout::Resolve) => {
            again("The AI service could not be reached in time")
        }
        Error::Timeout(_) => Failure::last(TOO_LONG),
        Error::HostNotFound => again("The host of the AI service was not found"),
        Error::ConnectionFailed => again("The AI service could not be reached"),
        Error::Rustls(_) | Error::Tls(_) => Failure::last(UNSAFE),
        // This is how a refused certificate comes back from under the connection.
        Error::Io(e) if e.kind() == std::io::ErrorKind::InvalidData => Failure::last(UNSAFE),
        Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            again("The AI service could not be reached")
        }
        Error::Io(_) => again("The connection to the AI service was lost"),
        Error::BodyExceedsLimit(_) => Failure::last("The reply of the AI service is too large"),
        _ => Failure::last("The reply of the AI service could not be read"),
    }
}

const UNSAFE: &str = "There was no safe connection to the AI service, or its certificate is wrong";

/// Half a second, then one, then two, each up to half as much longer, so that many callers
/// do not come back together.
fn backoff(tries: u32) -> Duration {
    let base = 500u64 << (tries - 1);
    let random = RandomState::new().hash_one(tries);
    Duration::from_millis(base + random % (base / 2))
}

/// The kind of an error, if it is one of the known ones. The text next to it is not used.
pub(crate) fn error_kind(body: &[u8]) -> Option<&'static str> {
    const KNOWN: &[&str] = &[
        "enforced_spend_limit_reached",
        "invalid_request_error",
        "authentication_error",
        "billing_error",
        "permission_error",
        "not_found_error",
        "conflict_error",
        "request_too_large",
        "rate_limit_error",
        "api_error",
        "timeout_error",
        "overloaded_error",
        "insufficient_quota",
        "credit_balance_exhausted",
        "organization_spend_limit_exceeded",
        "project_spend_limit_exceeded",
        "api_key_spend_limit_exceeded",
        "organization_usage_limit_exceeded",
        "slow_down",
        "rate_limit_exceeded",
        "invalid_api_key",
        "model_not_found",
        "context_length_exceeded",
        "server_error",
    ];
    let body: Json = serde_json::from_slice(body).ok()?;
    let error = &body["error"];
    [
        &error["details"]["error_code"],
        &error["code"],
        &error["type"],
    ]
    .iter()
    .find_map(|v| KNOWN.iter().find(|k| v.as_str() == Some(k)).copied())
}

//! `run("command")` and `File`. There is no sandbox: they can do what karta itself can.

use std::io::{ErrorKind, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{Args, Reply};
use crate::value::Value;

const MAX_TEXT: usize = 1 << 20;
const LOOK_EVERY: Duration = Duration::from_millis(10);
/// A command may leave something running that keeps its output open. Nobody waits for that.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);

/// A command in the shell, in a process group of its own, without the secrets of the program.
pub(super) fn shell(command: &str, hide: &[String]) -> Command {
    let mut c = Command::new("sh");
    c.arg("-c").arg(command).process_group(0);
    for name in hide {
        c.env_remove(name);
    }
    c
}

/// Ends a command and everything it started.
pub(super) fn kill(child: &mut Child) {
    let group = format!("-{}", child.id());
    let _ = Command::new("kill")
        .args(["-KILL", "--", &group])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// Reads everything, so that the command never waits for us, and keeps the beginning.
fn drain(from: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (to, rx) = mpsc::channel();
    if let Some(mut from) = from {
        std::thread::spawn(move || {
            let (mut kept, mut part) = (Vec::new(), [0; 8192]);
            while let Ok(n) = from.read(&mut part) {
                if n == 0 {
                    break;
                }
                let room = MAX_TEXT.saturating_sub(kept.len());
                kept.extend_from_slice(&part[..n.min(room)]);
            }
            let _ = to.send(String::from_utf8_lossy(&kept).into_owned());
        });
    }
    rx
}

pub(super) fn run(mut args: Args, hide: &[String], left: Duration) -> Reply {
    let command = args.text("command");
    let folder = args.text("in");
    let within = match args.take("timeout") {
        Some(Value::Duration(ms)) => Duration::from_millis(ms.max(1).unsigned_abs()).min(left),
        _ => left,
    };
    if !Path::new(&folder).is_dir() {
        return Reply::Failed(format!("There is no folder {folder}"));
    }
    let child = shell(&command, hide)
        .current_dir(&folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return Reply::Failed(format!("The command could not be started: {e}")),
    };
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let end = Instant::now() + within;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end => std::thread::sleep(LOOK_EVERY),
            Ok(None) => {
                kill(&mut child);
                return Reply::Lost("The command took too long and was ended".into());
            }
            Err(e) => {
                kill(&mut child);
                return Reply::Lost(format!("The command was lost: {e}"));
            }
        }
    };
    let text =
        |rx: mpsc::Receiver<String>| Value::Text(rx.recv_timeout(OUTPUT_GRACE).unwrap_or_default());
    // A command that was ended by a signal has no number.
    let code = status.code().unwrap_or(-1);
    Reply::Done(Value::Record(vec![
        ("code".into(), Value::Int(code.into())),
        ("text".into(), text(out)),
        ("error".into(), text(err)),
    ]))
}

/// What happens to a file is always known, so nothing here is ever lost.
pub(super) fn file(what: &str, mut args: Args) -> Reply {
    let path = args.text("path");
    let done = match what {
        "File.read" => read(&path),
        "File.write" => write(&path, &args.text("text")),
        _ => list(&path),
    };
    done.map_or_else(Reply::Failed, Reply::Done)
}

fn explain(path: &str, e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::NotFound => format!("There is no {path}"),
        ErrorKind::PermissionDenied => format!("{path} may not be used: no permission"),
        _ => format!("{path} cannot be used: {e}"),
    }
}

fn read(path: &str) -> Result<Value, String> {
    let fail = |e| explain(path, &e);
    let kind = std::fs::metadata(path).map_err(fail)?;
    if !kind.is_file() {
        return Err(format!("{path} is not a file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_TEXT as u64 + 1).read_to_end(&mut bytes))
        .map_err(fail)?;
    if bytes.len() > MAX_TEXT {
        return Err(format!("{path} is larger than 1 MB"));
    }
    String::from_utf8(bytes)
        .map(Value::Text)
        .map_err(|_| format!("{path} is not plain UTF-8 text"))
}

/// Writes next to the file and then puts it in its place, so that a crash never leaves half
/// a file, and doing it twice is the same as once.
fn write(path: &str, text: &str) -> Result<Value, String> {
    let fail = |e| explain(path, &e);
    // A link stays a link, and the file it points to is replaced.
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let Some(name) = real.file_name() else {
        return Err(format!("{path} is not the name of a file"));
    };
    if real.is_dir() {
        return Err(format!("{path} is a folder"));
    }
    let mut new = std::ffi::OsString::from(".");
    new.push(name);
    new.push(format!(".{}.new", std::process::id()));
    let new = real.with_file_name(new);
    let put = || -> std::io::Result<()> {
        std::fs::write(&new, text)?;
        if let Ok(old) = std::fs::metadata(&real) {
            std::fs::set_permissions(&new, old.permissions())?;
        }
        std::fs::File::open(&new)?.sync_all()?;
        std::fs::rename(&new, &real)
    };
    put().map_err(|e| {
        let _ = std::fs::remove_file(&new);
        fail(e)
    })?;
    Ok(Value::Unit)
}

fn list(path: &str) -> Result<Value, String> {
    let fail = |e| explain(path, &e);
    let mut names = Vec::new();
    for entry in std::fs::read_dir(path).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let mut name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() {
            name.push('/');
        }
        names.push(name);
    }
    names.sort();
    Ok(Value::List(names.into_iter().map(Value::Text).collect()))
}

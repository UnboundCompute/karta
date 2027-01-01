//! Kills a process around every save of the chat, and the real command at any moment.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use karta::engine::{Hook, Options};
use karta::webchat::WebChat;
use karta::{engine, webchat};
use serde_json::json;

use super::{ECHO, Web, program};
use crate::common::fakes::{FakeClock, FakeModel};
use crate::common::server::{Server, chat};
use crate::common::{NEVER, START, agent, compile, folder, point, until};

const FOLDER: &str = "KARTA_WEB_FOLDER";
const POINT: &str = "KARTA_WEB_POINT";
const SCRIPT: [(&str, &str); 5] = [
    ("Ann", "one"),
    ("Bob", "two"),
    ("Ann", "three"),
    ("Ann", "four"),
    ("Bob", "five"),
];

/// Not a test of its own: the process that gets killed. Does nothing in a normal run.
#[test]
pub(super) fn child() {
    let Ok(dir) = std::env::var(FOLDER) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let (die_at, kind) = point(&std::env::var(POINT).unwrap());
    // The lock is kept while dying, so no other thread gets past its own next point.
    let count = Mutex::new(0);
    let hook: Hook = Arc::new(move |what| {
        let mut n = count.lock().unwrap();
        println!("\nPOINT {what}");
        if kind.as_ref().is_some_and(|k| k != what) {
            return;
        }
        *n += 1;
        if *n == die_at {
            println!("\nDIE");
            loop {
                std::thread::park();
            }
        }
    });
    let people = webchat::names("Ann, Bob").unwrap();
    let file = dir.join("state.db-chat");
    let chat = WebChat::open(&file, Some(&people), false, Some(hook.clone())).unwrap();
    let chat = Arc::new(chat);
    let options = Options {
        chat: chat.clone(),
        model: Arc::new(FakeModel::default()),
        clock: Arc::new(FakeClock::new(START)),
        full_sync: false,
        hook: Some(hook),
        settings: Arc::default(),
    };
    let handle = engine::start(&dir.join("state.db"), compile(&agent(ECHO)), options).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| chat.hand_over(&handle).unwrap());
        let ids = chat.people().unwrap();
        // The page sends again whatever was not confirmed, so from the start here.
        for (i, (who, text)) in SCRIPT.iter().enumerate() {
            let id = ids.iter().find(|p| p.name == *who).unwrap().id;
            chat.accept(id, &format!("client-{i}"), text).unwrap();
            println!("\nACCEPTED {i}");
        }
        let answers = || {
            let all = ids.iter().map(|p| chat.after(p.id, 0).unwrap());
            all.flat_map(|p| p.messages).filter(|m| !m.mine).count()
        };
        until("all answers", || answers() == SCRIPT.len());
        handle.idle().unwrap();
        chat.close();
    });
    handle.stop().unwrap();
    println!("\nFINISHED");
}

/// Runs the child until it finishes or dies. Gives the points it passed, and if it died.
fn run(dir: &Path, die_at: &str) -> (Vec<String>, bool) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash::child", "--nocapture", "--test-threads=1"])
        .env(FOLDER, dir)
        .env(POINT, die_at)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut points, mut accepted, mut end) = (Vec::new(), BTreeSet::new(), None);
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if let Some(what) = line.strip_prefix("POINT ") {
            points.push(what.to_string());
        } else if let Some(i) = line.strip_prefix("ACCEPTED ") {
            accepted.insert(i.parse::<usize>().unwrap());
        } else if line == "DIE" {
            child.kill().unwrap();
            end = Some(true);
            break;
        } else if line == "FINISHED" {
            end = Some(false);
        }
    }
    child.wait().unwrap();
    // Whatever the page was told is there, whenever the process dies.
    if !accepted.is_empty() {
        let typed = column(dir, "-chat", "SELECT text FROM karta_messages WHERE mine");
        for i in accepted {
            assert!(typed.contains(&SCRIPT[i].1.to_string()), "{i} {typed:?}");
        }
    }
    (points, end.expect("the child neither finished nor died"))
}

fn column(dir: &Path, file: &str, sql: &str) -> Vec<String> {
    let conn = karta::store::read_only(&dir.join(format!("state.db{file}"))).unwrap();
    let mut stmt = conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

fn check(dir: &Path, about: &str) {
    for name in ["Ann", "Bob"] {
        let sql = |mine: &str| {
            format!(
                "SELECT m.text FROM karta_messages m JOIN karta_people p ON p.id = m.person
                 WHERE p.name = '{name}' AND {mine} ORDER BY seq"
            )
        };
        let mine = SCRIPT.iter().filter(|(n, _)| *n == name);
        let want: Vec<String> = mine.map(|(_, t)| (*t).into()).collect();
        assert_eq!(column(dir, "-chat", &sql("mine")), want, "{about}");
        // An answer whose sending was cut off is sent again a second later, and the next one
        // does not wait for it. So after a kill only the number of answers is certain.
        let mut want: Vec<String> = want.iter().map(|t| format!("got {t}")).collect();
        let mut got = column(dir, "-chat", &sql("NOT mine"));
        want.sort();
        got.sort();
        assert_eq!(got, want, "{about}");
    }
    let open = "SELECT text FROM karta_messages WHERE NOT taken";
    assert!(column(dir, "-chat", open).is_empty(), "{about}");
    let states = column(dir, "", "SELECT stage || outcome FROM karta_events");
    assert_eq!(states, ["donehandled"; 5], "{about}");
}

#[test]
fn killed_at_every_point_of_the_chat() {
    let dir = folder("web-crash-none");
    let (points, died) = run(&dir, NEVER);
    assert!(!died);
    check(&dir, "no crash");
    let all: BTreeSet<String> = points.into_iter().collect();
    for kind in [
        "before saving a typed message",
        "after saving a typed message",
        "before handing over",
        "after handing over",
        "before saving that it was taken",
        "after saving that it was taken",
        "before saving a delivery",
        "after saving a delivery",
        "before saving a group of the chat",
        "after saving a group of the chat",
        "before sending",
        "after sending",
    ] {
        assert!(all.contains(kind), "no point {kind}");
    }
    let next = AtomicUsize::new(1);
    let seen = Mutex::new((0, BTreeSet::new()));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    let dir = folder("web-crash");
                    // First every kind by its name, because which writes share a group is not
                    // the same in every run. Then one point after another.
                    let name = all.iter().nth(n - 1).map(|kind| format!("1 {kind}"));
                    let count = n.saturating_sub(all.len()).to_string();
                    let (points, died) = run(&dir, &name.unwrap_or(count));
                    if !died {
                        return;
                    }
                    let last = points.last().unwrap().clone();
                    // Once more in the middle of putting things right.
                    run(&dir, &(1 + n % 11).to_string());
                    run(&dir, NEVER);
                    check(&dir, &format!("point {n}, {last}"));
                    std::fs::remove_dir_all(&dir).unwrap();
                    let mut seen = seen.lock().unwrap();
                    seen.0 += 1;
                    seen.1.insert(last);
                }
            });
        }
    });
    let (n, died) = seen.into_inner().unwrap();
    println!("killed at {n} points of {} kinds", died.len());
    let missed: Vec<_> = all.difference(&died).collect();
    assert!(missed.is_empty(), "never died at {missed:?}");
}

#[test]
fn the_real_command_survives_kills_at_any_moment() {
    let dir = folder("web-kill");
    let server = Server::start([chat("yes")]);
    program(&dir, &server, ECHO);
    let rounds = 15;
    let mut sent = 0;
    for round in 0..rounds {
        let mut web = Web::start(&dir, &["--people", "Ann"]);
        let ann = web.id("Ann");
        let pid = web.child.id().to_string();
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(7 * round));
            Command::new("kill").args(["-KILL", &pid]).status().unwrap();
        });
        // As the page does: the next one only after this one was confirmed.
        loop {
            let body = json!({ "person": ann, "client": format!("client-{sent}"), "text": format!("m{sent}") });
            match web.try_post("/api/send", &body) {
                Some(got) => assert_eq!(got.status, 200, "{}", got.body),
                None => break,
            }
            sent += 1;
        }
        killer.join().unwrap();
        web.child.wait().unwrap();
    }
    let web = Web::start(&dir, &[]);
    let ann = web.id("Ann");
    let body =
        json!({ "person": ann, "client": format!("client-{sent}"), "text": format!("m{sent}") });
    assert_eq!(web.post("/api/send", &body).status, 200);
    println!("{} messages and {rounds} kills", sent + 1);
    let all = || {
        let (mut typed, mut got, mut after) = (Vec::new(), Vec::new(), 0);
        loop {
            let page = web.get(&format!("/api/state?person={ann}&after={after}"));
            for m in page["new"]["messages"].as_array().unwrap() {
                after = m["seq"].as_i64().unwrap();
                let list = if m["mine"] == true {
                    &mut typed
                } else {
                    &mut got
                };
                list.push(m["text"].as_str().unwrap().to_string());
            }
            if page["new"]["more"] == false {
                return (typed, got);
            }
        }
    };
    until("everything is answered", || all().1.len() > sent);
    std::thread::sleep(Duration::from_millis(200));
    let (typed, mut got) = all();
    let want: Vec<String> = (0..=sent).map(|n| format!("m{n}")).collect();
    assert_eq!(typed, want);
    let mut want: Vec<String> = want.iter().map(|m| format!("got {m}")).collect();
    want.sort();
    got.sort();
    assert_eq!(got, want);
}

//! Writes that are saved together.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use karta::engine::Hook;
use karta::webchat;
use karta::webchat::{No, WebChat};

use crate::common::{Hold, folder, times, until_grouped};

/// Several people type at the same moment, while the file is held by one of them.
fn typed_together(chat: &WebChat, hold: &Hold, first: &'static str) -> Vec<Result<i64, No>> {
    let ids = chat.people().unwrap();
    hold.at(first);
    std::thread::scope(|s| {
        let one = s.spawn(|| chat.accept(ids[0].id, "client-first", "first"));
        hold.wait();
        let type_it = |i: usize| {
            // Every third one uses the ID of another message, and is refused.
            let client = match i % 3 {
                0 => "client-first".into(),
                _ => format!("client-{i}"),
            };
            chat.accept(ids[i % ids.len()].id, &client, &format!("text {i}"))
        };
        let rest: Vec<_> = (1..10).map(|i| s.spawn(move || type_it(i))).collect();
        std::thread::sleep(Duration::from_millis(50));
        hold.at("before saving a group of the chat");
        hold.go();
        hold.wait();
        // Nothing of the open group can be seen, and nobody was told.
        let seen = |p: &webchat::Person| chat.after(p.id, 0).unwrap().messages.len();
        let seen: usize = ids.iter().map(seen).sum();
        let done = rest.iter().filter(|t| t.is_finished()).count();
        assert!(done <= seen, "{done} were told, {seen} are saved");
        hold.go();
        let all = std::iter::once(one).chain(rest);
        all.map(|t| t.join().unwrap()).collect()
    })
}

#[test]
fn a_refused_write_undoes_only_itself() {
    until_grouped(|| {
        let hold = Arc::new(Hold::default());
        let file = folder("web-group").join("chat");
        let chat = WebChat::open(&file, None, false, Some(hold.hook())).unwrap();
        // All others wait until the first one is saved, and then share a group.
        let results = typed_together(&chat, &hold, "after saving a group of the chat");
        for (i, r) in results.iter().enumerate() {
            match i {
                3 | 6 | 9 => assert!(matches!(r, Err(No::Clash(_))), "{i}"),
                _ => assert!(r.is_ok(), "{i}"),
            }
        }
        let people = chat.people().unwrap();
        let all = people.iter().map(|p| chat.after(p.id, 0).unwrap());
        assert_eq!(all.flat_map(|m| m.messages).count(), 7);
        let groups = hold.groups();
        groups.iter().any(|g| times(g, "a typed message") > 3)
    });
}

#[test]
fn a_group_of_the_chat_that_is_never_saved_is_confirmed_to_nobody() {
    let broken = AtomicBool::new(false);
    let hook: Hook = Arc::new(move |what| {
        if what == "before saving a group of the chat" && !broken.swap(true, Ordering::SeqCst) {
            // So that the others are waiting by then.
            std::thread::sleep(Duration::from_millis(50));
            panic!("on purpose");
        }
    });
    let file = folder("web-group-lost").join("chat");
    let chat = WebChat::open(&file, None, false, Some(hook)).unwrap();
    let id = chat.people().unwrap()[0].id;
    let told: Vec<bool> = std::thread::scope(|s| {
        let chat = &chat;
        let type_it = |i| move || chat.accept(id, &format!("client-{i}"), "hi").is_ok();
        let all: Vec<_> = (0..8).map(|i| s.spawn(type_it(i))).collect();
        all.into_iter().map(|t| t.join().unwrap_or(false)).collect()
    });
    assert!(told.contains(&false));
    let saved = chat.after(id, 0).unwrap().messages;
    for (i, told) in told.into_iter().enumerate() {
        let client = Some(format!("client-{i}"));
        assert_eq!(saved.iter().any(|m| m.client == client), told, "{i}");
    }
}

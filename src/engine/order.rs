//! Which actions of one agent wait for each other, as conditions for SQL on an action `a`.

/// The ids of the work of an action, or its event with a minus, and of all that it belongs to.
fn above(action: &str) -> String {
    format!(
        "(WITH RECURSIVE above(id) AS (
            SELECT COALESCE({action}.work, -{action}.event) UNION
            SELECT COALESCE(w.parent, w.kept_by) FROM karta_work w JOIN above ON w.id = above.id
            WHERE COALESCE(w.parent, w.kept_by) IS NOT NULL)
          SELECT id FROM above)"
    )
}

/// One at a time for each agent, so that a person reads messages in the right order. A message
/// whose result was lost still comes first, until it is there or the time for trying again is
/// over. Other actions wait for such a one only while it goes out, as it may be tried for a day.
/// Those of different branches of one `parallel for` do not wait for each other.
///
/// `?2` is the time and `?3` the ids of the actions that are out.
pub(super) fn must_wait() -> String {
    format!(
        "EXISTS (SELECT 1 FROM karta_actions b
           WHERE b.agent = a.agent AND b.state IN ('sending','recovering')
             AND CASE WHEN b.state = 'sending' THEN 1
                 WHEN a.action = 'send' THEN b.action = 'send'
                 ELSE b.action <> 'send' AND (b.next <= ?2
                   OR b.id IN (SELECT value FROM json_each(?3))) END
             AND (a.action = 'send' OR b.action = 'send' OR NOT EXISTS (
               SELECT 1 FROM karta_work v JOIN karta_work w ON w.parent = v.parent
                 AND w.turn = v.turn AND w.id <> v.id
               WHERE v.parent IS NOT NULL AND v.id IN {} AND w.id IN {})))",
        above("a"),
        above("b")
    )
}

/// Code after a `try` goes on at once, but an action with code waits until what was done before
/// it is taken back. Otherwise a late `undo` could hit what was just done again. The same holds
/// for a case that its person has begun again after a cancel. Messages do not wait.
pub(super) fn undo_first() -> String {
    let above = above("a");
    let again = "u.flow IN (SELECT g.id FROM karta_flows f JOIN karta_flows g
                   ON g.agent = f.agent AND g.person = f.person AND g.name = f.name AND g.id < f.id
                 WHERE f.id = a.flow)";
    format!(
        "EXISTS (SELECT 1 FROM karta_action_code c WHERE c.action = a.id) AND (
           EXISTS (SELECT 1 FROM karta_action_code p JOIN karta_actions u ON u.id = p.action
             WHERE p.undo IN ('asked','sending','recovering') AND u.agent = a.agent
               AND (COALESCE(p.undo_for, u.work, -u.event) IN {above} OR {again}))
           -- Its result is not known, and if it was done, it is undone.
           OR EXISTS (SELECT 1 FROM karta_actions u JOIN karta_action_code p ON p.action = u.id
             WHERE u.state IN ('sending','recovering') AND p.undo = 'after' AND u.agent = a.agent
               AND (COALESCE(p.undo_for, u.work, -u.event) IN {above} OR {again})))"
    )
}

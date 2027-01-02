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

/// One at a time for each agent, so that a person reads messages in the right order.
pub(super) fn must_wait() -> &'static str {
    "EXISTS (SELECT 1 FROM karta_actions b WHERE b.state = 'sending' AND b.agent = a.agent)"
}

/// Code after a `try` goes on at once, but an action with code waits until what was done before
/// it is taken back. Otherwise a late `undo` could hit what was just done again. Messages do
/// not wait.
pub(super) fn undo_first() -> String {
    let above = above("a");
    format!(
        "EXISTS (SELECT 1 FROM karta_action_code c WHERE c.action = a.id) AND (
           EXISTS (SELECT 1 FROM karta_action_code p JOIN karta_actions u ON u.id = p.action
             WHERE p.undo IN ('asked','sending','recovering') AND u.agent = a.agent
               AND COALESCE(p.undo_for, u.work, -u.event) IN {above})
           -- Its result is not known, and if it was done, it is undone.
           OR EXISTS (SELECT 1 FROM karta_actions u JOIN karta_action_code p ON p.action = u.id
             WHERE u.state IN ('sending','recovering') AND p.undo = 'after' AND u.agent = a.agent
               AND COALESCE(p.undo_for, u.work, -u.event) IN {above}))"
    )
}

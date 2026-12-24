//! Aggregation across sessions (SPEC section 6).

use std::time::Instant;

use crate::session::{Registry, Session, State};

/// The highest-priority state among the sessions in `scope`; idle when there
/// are none. `None` is every session (`priority` mode); `Some(folder)` is the
/// sessions working in that folder or below it (`per-project` mode).
pub fn aggregate(registry: &Registry, scope: Option<&str>) -> State {
    in_scope(registry, scope)
        .map(|s| s.state)
        .max()
        .unwrap_or(State::Idle)
}

/// Since when the longest-waiting session in `scope` has waited for the user.
pub fn waiting_since(registry: &Registry, scope: Option<&str>) -> Option<Instant> {
    in_scope(registry, scope)
        .filter(|s| s.state.waits_for_user())
        .map(|s| s.since)
        .min()
}

fn in_scope<'a>(
    registry: &'a Registry,
    scope: Option<&'a str>,
) -> impl Iterator<Item = &'a Session> {
    registry
        .sessions()
        .map(|(_, s)| s)
        .filter(move |s| scope.is_none_or(|folder| in_folder(s.cwd.as_deref(), folder)))
}

/// Is `cwd` the folder or inside it? Separators and case do not matter, so a
/// path typed with `/` matches what Claude Code reports with `\\` on Windows.
pub(crate) fn in_folder(cwd: Option<&str>, folder: &str) -> bool {
    let norm = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_lowercase();
    let (Some(cwd), folder) = (cwd.map(norm), norm(folder)) else {
        return false;
    };
    cwd.strip_prefix(&folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::HookEvent;
    use std::time::Duration;

    fn ev(session: &str, name: &str, cwd: Option<&str>) -> HookEvent {
        HookEvent {
            session_id: session.into(),
            hook_event_name: name.into(),
            cwd: cwd.map(String::from),
            agent_id: None,
            agent_type: None,
            notification_type: None,
            ..Default::default()
        }
    }

    #[test]
    fn no_sessions_is_idle() {
        assert_eq!(aggregate(&Registry::default(), None), State::Idle);
    }

    #[test]
    fn priority_order() {
        use State::*;
        let mut order = [
            Working,
            PlanReady,
            Idle,
            NeedsInput,
            RateLimited,
            Done,
            Compacting,
            Error,
            Thinking,
        ];
        order.sort();
        assert_eq!(
            order,
            [
                Idle,
                Done,
                Compacting,
                Thinking,
                Working,
                Error,
                RateLimited,
                PlanReady,
                NeedsInput
            ]
        );
    }

    #[test]
    fn waiting_session_wins_over_working_session() {
        let mut r = Registry::default();
        let t = Instant::now();
        r.apply(&ev("a", "PreToolUse", None), t);
        r.apply(&ev("b", "PermissionRequest", None), t);
        r.apply(&ev("c", "Stop", None), t);
        assert_eq!(aggregate(&r, None), State::NeedsInput);
        r.apply(&ev("b", "SessionEnd", None), t);
        assert_eq!(aggregate(&r, None), State::Working);
        r.apply(&ev("a", "SessionEnd", None), t);
        assert_eq!(aggregate(&r, None), State::Done);
    }

    #[test]
    fn a_scope_sees_only_sessions_in_its_folder() {
        let mut r = Registry::default();
        let t = Instant::now();
        r.apply(&ev("a", "PreToolUse", Some(r"C:\Development\Shop\api")), t);
        r.apply(
            &ev("b", "PermissionRequest", Some(r"C:\Development\shop-old")),
            t,
        );
        r.apply(&ev("c", "Stop", None), t);
        assert_eq!(aggregate(&r, Some("c:/development/shop/")), State::Working);
        assert_eq!(
            aggregate(&r, Some(r"C:\Development\shop-old")),
            State::NeedsInput
        );
        assert_eq!(aggregate(&r, Some(r"C:\Elsewhere")), State::Idle);
        assert_eq!(aggregate(&r, None), State::NeedsInput);

        // The wait is the scope's own, counted from its longest-waiting session.
        let later = t + Duration::from_secs(60);
        r.apply(&ev("d", "PermissionRequest", None), later);
        assert_eq!(waiting_since(&r, None), Some(t));
        assert_eq!(waiting_since(&r, Some("c:/development/shop")), None);
        r.apply(&ev("b", "PostToolUse", None), later);
        assert_eq!(waiting_since(&r, None), Some(later));
    }
}

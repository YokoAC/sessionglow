//! HTTP hook endpoint on loopback (SPEC sections 5 and 11).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::header::{HOST, ORIGIN};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use tokio::net::TcpListener;

use crate::daemon::{Daemon, Status};
use crate::session::HookEvent;

pub type Shared = Arc<Mutex<Daemon>>;

/// Hook payloads are small; tool inputs can be large but we do not need them
/// to arrive intact beyond this size.
// shortcut: oversized payloads (e.g. a Write with a huge file) are rejected with 413 and that
// event is lost; move to a streaming parser if real sessions hit this.
const MAX_BODY: usize = 8 * 1024 * 1024;

pub fn router(daemon: Shared) -> Router {
    Router::new()
        .route("/hook", post(hook))
        .route("/usage", post(usage))
        .route("/status", get(status))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
        .with_state(daemon)
}

/// Bind the hook endpoint. Loopback only, never a public interface.
pub async fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", port)).await
}

/// Serve until Ctrl+C, then restore the sinks.
pub async fn serve(listener: TcpListener, daemon: Shared) -> std::io::Result<()> {
    let ticker = tokio::spawn({
        let daemon = daemon.clone();
        async move {
            let mut every = tokio::time::interval(Duration::from_secs(1));
            loop {
                every.tick().await;
                daemon.lock().unwrap().tick(Instant::now());
            }
        }
    });
    let result = axum::serve(listener, router(daemon.clone()))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await;
    ticker.abort();
    daemon.lock().unwrap().shutdown();
    result
}

/// Browsers always send `Origin` on cross-site POSTs and a foreign `Host` on
/// DNS-rebinding attempts; Claude Code and the CLI send neither.
fn is_local(headers: &HeaderMap) -> bool {
    if headers.contains_key(ORIGIN) {
        return false;
    }
    let Some(host) = headers.get(HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let name = host
        .rsplit_once(':')
        .filter(|(_, port)| port.parse::<u16>().is_ok())
        .map_or(host, |(name, _)| name);
    matches!(name, "127.0.0.1" | "localhost" | "[::1]")
}

async fn hook(
    State(daemon): State<Shared>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    if !is_local(&headers) {
        return StatusCode::FORBIDDEN;
    }
    // `/hook?agent=codex`, `/hook?agent=copilot&event=preToolUse`.
    let param = |name: &str| {
        query
            .as_deref()
            .into_iter()
            .flat_map(|q| q.split('&'))
            .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
    };
    // Only the agent names we know are kept.
    let agent = param("agent").and_then(crate::Agent::parse);
    let parsed = match agent {
        Some(crate::Agent::Copilot | crate::Agent::Grok | crate::Agent::Antigravity) => {
            serde_json::from_slice::<CamelEvent>(&body)
                .ok()
                .and_then(|c| c.into_event(agent, param("event")))
        }
        Some(crate::Agent::Cursor) => {
            serde_json::from_slice::<CursorEvent>(&body)
                .ok()
                .map(|c| HookEvent {
                    session_id: c.conversation_id,
                    hook_event_name: format!("cursor.{}", c.hook_event_name),
                    cwd: c.workspace_roots.into_iter().next().or(c.cwd),
                    agent_id: None,
                    agent_type: None,
                    notification_type: None,
                    ..Default::default()
                })
        }
        _ => serde_json::from_slice::<HookEvent>(&body).ok(),
    };
    let Some(mut ev) = parsed else {
        return StatusCode::BAD_REQUEST;
    };
    ev.agent = agent;
    daemon.lock().unwrap().handle(&ev, Instant::now());
    // Empty 2xx body: Claude Code treats it as success with no decision.
    StatusCode::OK
}

/// Usage figures from our mod in Claude Code (`claude-mod.js`).
async fn usage(State(daemon): State<Shared>, headers: HeaderMap, body: Bytes) -> StatusCode {
    if !is_local(&headers) {
        return StatusCode::FORBIDDEN;
    }
    let Ok(report) = serde_json::from_slice::<crate::usage::Report>(&body) else {
        return StatusCode::BAD_REQUEST;
    };
    daemon.lock().unwrap().report(&report);
    StatusCode::OK
}

/// A camelCase payload. Copilot CLI's carries no event name: its hook
/// command passes it in the query instead. Grok Build CLI's and
/// Antigravity's have `hookEventName`; Antigravity calls the session
/// `conversationId`. Same privacy rule: nothing else is read.
#[derive(serde::Deserialize)]
struct CamelEvent {
    #[serde(rename = "sessionId", alias = "conversationId")]
    session_id: String,
    /// Antigravity: the top-level conversation a subagent belongs to.
    #[serde(default, rename = "rootConversationId")]
    root: Option<String>,
    #[serde(default, rename = "hookEventName")]
    hook_event_name: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default, rename = "agentId")]
    agent_id: Option<String>,
    #[serde(default, rename = "agentType")]
    agent_type: Option<String>,
    #[serde(default, alias = "notificationType")]
    notification_type: Option<String>,
}

/// Cursor desktop's payload: the session is `conversation_id`, the folder
/// the first workspace root.
#[derive(serde::Deserialize)]
struct CursorEvent {
    conversation_id: String,
    hook_event_name: String,
    #[serde(default)]
    workspace_roots: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
}

impl CamelEvent {
    /// `None` when the event has no name.
    fn into_event(
        self,
        agent: Option<crate::Agent>,
        query_event: Option<&str>,
    ) -> Option<HookEvent> {
        let mut hook_event_name = match agent {
            Some(crate::Agent::Copilot) => format!("copilot.{}", query_event?),
            _ => self.hook_event_name?,
        };
        let (mut session_id, mut agent_id) = (self.session_id, self.agent_id);
        // An Antigravity subagent is its own conversation: it counts for
        // the top-level one, and its end is not the session's.
        if let Some(root) = self.root.filter(|r| !r.is_empty() && *r != session_id) {
            agent_id = Some(std::mem::replace(&mut session_id, root));
            if hook_event_name == "Stop" {
                hook_event_name = "SubagentStop".into();
            }
        }
        Some(HookEvent {
            session_id,
            hook_event_name,
            cwd: self.cwd,
            agent_id,
            agent_type: self.agent_type,
            notification_type: self.notification_type,
            ..Default::default()
        })
    }
}

async fn status(
    State(daemon): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<Status>, StatusCode> {
    if !is_local(&headers) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(Json(daemon.lock().unwrap().status(Instant::now())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::request;
    use crate::daemon::Output;
    use crate::daemon::tests::Recorder;
    use crate::session::{SessionConfig, State as S};
    use axum::http::HeaderValue;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(k, v)| (k.parse().unwrap(), HeaderValue::from_static(v)))
            .collect::<HeaderMap>()
    }

    #[test]
    fn only_loopback_hosts_without_origin_pass() {
        for host in [
            "127.0.0.1:17360",
            "localhost:17360",
            "localhost",
            "[::1]:17360",
            "[::1]",
        ] {
            assert!(is_local(&headers(&[("host", host)])), "{host}");
        }
        for host in [
            "evil.example:17360",
            "192.168.1.5:17360",
            "127.0.0.1.evil.example",
        ] {
            assert!(!is_local(&headers(&[("host", host)])), "{host}");
        }
        assert!(!is_local(&headers(&[])));
        assert!(!is_local(&headers(&[
            ("host", "127.0.0.1:17360"),
            ("origin", "https://evil.example")
        ])));
    }

    /// Real socket, real HTTP: fixtures in, sink calls and /status out.
    #[tokio::test(flavor = "multi_thread")]
    async fn hook_endpoint_end_to_end() {
        let rec = Recorder::default();
        let daemon: Shared = Arc::new(Mutex::new(Daemon::new(
            SessionConfig::default(),
            vec![Output::all(rec.clone())],
        )));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve(listener, daemon.clone()));

        let call = move |method: &'static str, path: &'static str, body: &'static str| async move {
            tokio::task::spawn_blocking(move || request(port, method, path, body))
                .await
                .unwrap()
                .unwrap()
        };
        macro_rules! fixture {
            ($name:literal) => {
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tests/fixtures/",
                    $name,
                    ".json"
                ))
            };
        }

        let post = |body| call("POST", "/hook", body);
        assert_eq!(post(fixture!("user_prompt_submit")).await.0, 200);
        assert_eq!(post(fixture!("permission_request")).await.0, 200);
        assert_eq!(post("not json").await.0, 400);
        assert_eq!(post("{}").await.0, 400);

        // Copilot CLI: camelCase payload, event name in the query.
        let copilot = fixture!("copilot_pre_tool_use");
        let hook = |event| call("POST", event, copilot);
        assert_eq!(hook("/hook?agent=copilot&event=preToolUse").await.0, 200);
        assert_eq!(hook("/hook?agent=copilot&event=sessionEnd").await.0, 200);
        assert_eq!(call("POST", "/hook?agent=copilot", copilot).await.0, 400);

        // Grok Build CLI: camelCase payload with the event name inside.
        let grok = fixture!("grok_pre_tool_use");
        assert_eq!(call("POST", "/hook?agent=grok", grok).await.0, 200);
        assert_eq!(call("POST", "/hook", grok).await.0, 400);
        {
            let d = daemon.lock().unwrap();
            let s = d.status(Instant::now()).sessions;
            let grok = s.iter().find(|s| s.agent == Some(crate::Agent::Grok));
            assert_eq!(grok.map(|s| s.state), Some(S::Working));
        }
        let end = r#"{ "hookEventName": "SessionEnd", "sessionId": "grok-91ab" }"#;
        assert_eq!(call("POST", "/hook?agent=grok", end).await.0, 200);

        // Antigravity: a subagent conversation counts for its top-level one.
        let sub = fixture!("antigravity_pre_tool_use");
        let agy = |body| call("POST", "/hook?agent=antigravity", body);
        assert_eq!(agy(sub).await.0, 200);
        let running = |daemon: &Shared| {
            let s = daemon.lock().unwrap().status(Instant::now()).sessions;
            let s = s
                .iter()
                .find(|s| s.agent == Some(crate::Agent::Antigravity));
            s.map(|s| (s.state, s.subagents.len()))
        };
        assert_eq!(running(&daemon), Some((S::Working, 1)));
        let stop = r#"{ "conversationId": "agy-sub-2", "rootConversationId": "agy-77d0", "hookEventName": "Stop", "cwd": "" }"#;
        assert_eq!(agy(stop).await.0, 200);
        assert_eq!(running(&daemon), Some((S::Working, 0)));
        let stop = r#"{ "conversationId": "agy-77d0", "rootConversationId": "agy-77d0", "hookEventName": "Stop", "cwd": "" }"#;
        assert_eq!(agy(stop).await.0, 200);
        assert_eq!(running(&daemon), Some((S::Done, 0)));
        // Antigravity has no session end event: drop it by hand here.
        daemon.lock().unwrap().handle(
            &HookEvent {
                session_id: "agy-77d0".into(),
                hook_event_name: "SessionEnd".into(),
                cwd: None,
                agent_id: None,
                agent_type: None,
                notification_type: None,
                ..Default::default()
            },
            Instant::now(),
        );

        // Cursor desktop: conversation_id and workspace_roots.
        let cursor = fixture!("cursor_stop");
        assert_eq!(call("POST", "/hook?agent=cursor", cursor).await.0, 200);
        {
            let d = daemon.lock().unwrap();
            let s = d.status(Instant::now()).sessions;
            let cursor = s.iter().find(|s| s.agent == Some(crate::Agent::Cursor));
            let cursor = cursor.expect("a Cursor session");
            assert_eq!(
                (cursor.state, cursor.project.as_str()),
                (S::Done, "webshop-api")
            );
        }
        let end = r#"{ "conversation_id": "cur-3f0c", "hook_event_name": "sessionEnd" }"#;
        assert_eq!(call("POST", "/hook?agent=cursor", end).await.0, 200);

        let (code, body) = call("GET", "/status", "").await;
        assert_eq!(code, 200);
        let group = daemon.lock().unwrap().status(Instant::now()).sessions[0]
            .group
            .clone();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({
                "state": "needs_input",
                "paused": false,
                "quiet": false,
                "sessions": [{
                    "project": "my-project", "group": group, "state": "needs_input", "seconds": 0,
                    "history": [
                        { "state": "idle", "seconds_ago": 0 },
                        { "state": "thinking", "seconds_ago": 0 },
                        { "state": "needs_input", "seconds_ago": 0 }
                    ],
                    "subagents": []
                }],
                "last_event_seconds": 0,
                "waiting_seconds": 0,
                "escalation": 0
            })
        );

        // The usage mod: context for a known session, limits for the account.
        let report = r#"{ "session_id": "abc123", "context_window": { "used_percentage": 62.4 },
            "rate_limits": { "five_hour": { "used_percentage": 23.5, "resets_at": 99999999999 },
            "seven_day": { "used_percentage": 90, "resets_at": 1 } } }"#;
        assert_eq!(call("POST", "/usage", report).await.0, 200);
        assert_eq!(call("POST", "/usage", "{}").await.0, 400);
        {
            let status = daemon.lock().unwrap().status(Instant::now());
            assert_eq!(status.sessions[0].context, Some(62));
            let usage = status.usage.expect("limits");
            assert_eq!(usage.five_hour.map(|g| g.percent), Some(24));
            assert_eq!(usage.seven_day, None, "its reset time has passed");
        }

        assert_eq!(post(fixture!("session_end")).await.0, 200);
        assert_eq!(
            *rec.0.lock().unwrap(),
            [Some(S::Thinking), Some(S::NeedsInput), None]
        );
    }
}

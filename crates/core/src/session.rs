//! Session registry and state machine (SPEC section 5).
//!
//! Time is passed in as `Instant` so the lifecycle rules are testable without sleeping.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Session state. Variant order is the aggregation priority, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Idle,
    Done,
    Compacting,
    Thinking,
    Working,
    Error,
    RateLimited,
    PlanReady,
    NeedsInput,
}

impl State {
    /// Between a prompt and its answer: tool calls switch these two all the time.
    pub fn is_busy(self) -> bool {
        matches!(self, State::Thinking | State::Working)
    }

    /// The session cannot go on before the user answers.
    pub fn waits_for_user(self) -> bool {
        matches!(self, State::NeedsInput | State::PlanReady)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Done => "done",
            State::Thinking => "thinking",
            State::Working => "working",
            State::Error => "error",
            State::Compacting => "compacting",
            State::RateLimited => "rate_limited",
            State::PlanReady => "plan_ready",
            State::NeedsInput => "needs_input",
        }
    }
}

/// The only payload fields we read. Everything else (prompts, tool inputs,
/// transcript paths) is dropped by serde at the boundary and never stored.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HookEvent {
    pub session_id: String,
    pub hook_event_name: String,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Present when the hook fired inside a subagent. Its activity counts for
    /// the parent session and is also kept per subagent.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// The subagent's kind, e.g. `Explore`: its label in the overview.
    #[serde(default)]
    pub agent_type: Option<String>,
    #[serde(default)]
    pub notification_type: Option<String>,
    /// The tool is the one that asks to approve a plan. The tool's name is
    /// compared here and dropped, never kept.
    #[serde(default, rename = "tool_name", deserialize_with = "is_plan_tool")]
    pub plan: bool,
    /// The turn failed on a usage limit. Same rule: compared and dropped.
    #[serde(default, rename = "error", deserialize_with = "is_rate_limit")]
    pub rate_limited: bool,
    /// Which agent sent it, when not Claude Code. Set by the intake from the
    /// request, never read from the payload.
    #[serde(skip)]
    pub agent: Option<crate::Agent>,
}

// Any JSON value is accepted: other agents put objects or null in these fields.
fn is_plan_tool<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(d)? == "ExitPlanMode")
}

fn is_rate_limit<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(d)? == "rate_limit")
}

#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// How long `done` stays before it becomes `idle`.
    pub done_decay: Duration,
    /// Drop a session with no events for this long (covers a missing SessionEnd).
    pub stale_after: Duration,
    /// Treat the `idle_prompt` notification as `needs_input`.
    pub idle_prompt_needs_input: bool,
    /// Outputs hold `thinking` or `working` at least this long before
    /// switching to the other, so quick tool calls do not flicker.
    pub min_dwell: Duration,
    /// `done` waits for the user instead of fading after `done_decay`: see
    /// `Registry::tick`.
    pub done_until_seen: bool,
    /// With `done_until_seen`: the longest `done` stays, seen or not.
    pub done_limit: Duration,
}

/// No keyboard or mouse input for this long counts as away from the PC.
pub const AWAY_AFTER: Duration = Duration::from_secs(60);

/// A compaction whose end was never reported (it failed or was interrupted)
/// is taken as over after this long.
const COMPACTING_LIMIT: Duration = Duration::from_secs(5 * 60);

/// A session that waits for the user sends nothing, so silence does not mean that
/// it is gone. After this long it is taken as gone all the same.
const WAITING_LIMIT: Duration = Duration::from_secs(12 * 60 * 60);

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            done_decay: Duration::from_secs(30),
            stale_after: Duration::from_secs(30 * 60),
            idle_prompt_needs_input: false,
            min_dwell: Duration::ZERO,
            done_until_seen: false,
            done_limit: Duration::from_secs(60 * 60),
        }
    }
}

/// How many state changes a session remembers for the overview timeline.
const HISTORY: usize = 120;

#[derive(Debug, Clone)]
pub struct Session {
    pub agent: Option<crate::Agent>,
    pub state: State,
    pub cwd: Option<String>,
    /// Where `cwd` belongs: its repository, found on disk when `cwd` changes.
    pub home: Option<Home>,
    /// When the current state was entered.
    pub since: Instant,
    pub last_seen: Instant,
    /// When each state was entered, oldest first; the last entry is the
    /// current state. States and times only, capped at `HISTORY`.
    pub history: VecDeque<(Instant, State)>,
    /// Running subagents by `agent_id`.
    pub subagents: BTreeMap<String, Subagent>,
    /// How full the context is, in percent, when the usage gauge is on.
    pub context: Option<u8>,
    /// Who waits for the user: subagents by `agent_id`, `None` is the main
    /// agent. Empty while waiting: not known, the prompt came as a notification.
    asking: BTreeSet<Option<String>>,
}

#[derive(Debug, Clone)]
pub struct Subagent {
    /// Its kind as the agent names it, when given.
    pub name: Option<String>,
    pub state: State,
    pub since: Instant,
    pub last_seen: Instant,
}

impl Session {
    fn new(agent: Option<crate::Agent>, now: Instant) -> Self {
        Self {
            agent,
            state: State::Idle,
            cwd: None,
            home: None,
            since: now,
            last_seen: now,
            history: VecDeque::from([(now, State::Idle)]),
            subagents: BTreeMap::new(),
            context: None,
            asking: BTreeSet::new(),
        }
    }

    fn set(&mut self, state: State, now: Instant) {
        if self.state == state {
            return;
        }
        self.state = state;
        self.since = now;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back((now, state));
        if !state.waits_for_user() {
            self.asking.clear();
        }
        // The turn is over: whatever subagents it had are gone with it.
        if matches!(
            state,
            State::Done | State::Idle | State::Error | State::RateLimited
        ) {
            self.subagents.clear();
        }
    }

    /// Compaction is over: back to work if it interrupted a turn, else idle.
    fn compacted(&mut self, now: Instant) {
        if self.state == State::Compacting {
            let before = self.history.iter().rev().nth(1).map(|h| h.1);
            let busy = matches!(before, Some(State::Thinking | State::Working));
            self.set(if busy { State::Thinking } else { State::Idle }, now);
        }
    }

    /// Project folder name: the last component of the repository's folder,
    /// or of `cwd` outside a repository; either separator.
    pub fn project(&self) -> &str {
        self.home
            .as_ref()
            .map(|h| h.root.as_str())
            .or(self.cwd.as_deref())
            .and_then(|c| c.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next())
            .filter(|p| !p.is_empty())
            .unwrap_or("unknown")
    }

    /// Opaque key shared by the sessions of one project: same repository
    /// (worktrees included), else same folder, else the session alone. A
    /// hash, so `/status` keeps exposing folder names only, never paths.
    pub fn group(&self, session_id: &str) -> String {
        use std::hash::{Hash, Hasher};
        let folder = self.home.as_ref().map(|h| &h.root).or(self.cwd.as_ref());
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        match folder {
            // As in `aggregate::in_folder`: separators and case do not matter.
            Some(f) => f
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_lowercase()
                .hash(&mut hasher),
            None => ("session", session_id).hash(&mut hasher),
        }
        format!("{:016x}", hasher.finish())
    }
}

/// The repository a working folder belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    /// The main checkout's folder, also for a session in a linked worktree.
    pub root: String,
    /// The worktree's folder name, when `cwd` is in a linked worktree.
    pub worktree: Option<String>,
}

/// Find the repository around `cwd`: the nearest folder holding `.git`. A
/// linked worktree has a `.git` file naming `<main>/.git/worktrees/<name>`,
/// which leads to the main checkout. Local file checks only, no git process;
/// `None` outside a repository.
// shortcut: runs inside the hook handler (only when a session's cwd changes); move it to a
// thread if a cwd on a slow network drive ever delays hook answers.
pub fn locate(cwd: &str) -> Option<Home> {
    use std::path::{Component, Path, PathBuf};
    let dir = Path::new(cwd)
        .ancestors()
        .find(|d| d.join(".git").exists())?;
    let here = || Home {
        root: dir.to_string_lossy().into_owned(),
        worktree: None,
    };
    let dot_git = dir.join(".git");
    // A `.git` file is one short line; anything bigger is not ours to read.
    if dot_git.is_dir() || dot_git.metadata().is_ok_and(|m| m.len() > 4096) {
        return Some(here());
    }
    let text = std::fs::read_to_string(&dot_git).unwrap_or_default();
    let Some(gitdir) = text.lines().find_map(|l| l.strip_prefix("gitdir:")) else {
        return Some(here());
    };
    // Resolve `..` by hand: the path may be relative, and need not exist.
    let target = dir.join(gitdir.trim());
    let mut parts: Vec<Component> = Vec::new();
    for part in target.components() {
        match part {
            Component::ParentDir => drop(parts.pop()),
            Component::CurDir => {}
            other => parts.push(other),
        }
    }
    let is = |c: &Component, name: &str| c.as_os_str() == name;
    // `<main>/.git/worktrees/<name>`; a submodule (`.git/modules/..`) is its own project.
    let n = parts.len();
    if n < 4 || !is(&parts[n - 3], ".git") || !is(&parts[n - 2], "worktrees") {
        return Some(here());
    }
    let root: PathBuf = parts[..n - 3].iter().collect();
    Some(Home {
        root: root.to_string_lossy().into_owned(),
        worktree: dir.file_name().map(|f| f.to_string_lossy().into_owned()),
    })
}

enum Action {
    /// Create the session as idle if unknown, otherwise leave its state alone.
    Start,
    Set(State),
    /// Compaction is over: see `Session::compacted`.
    Compacted,
    /// Refresh `last_seen` of a known session only.
    Touch,
    Remove,
}

/// Event to state mapping (SPEC section 5). `None` means "not our event".
fn action_for(ev: &HookEvent, cfg: &SessionConfig) -> Option<Action> {
    Some(match ev.hook_event_name.as_str() {
        // Also fires on resume and compaction, so it must not reset a busy session.
        "SessionStart" => Action::Start,
        "UserPromptSubmit" | "PostToolUse" | "PostToolUseFailure" | "ElicitationResult" => {
            Action::Set(State::Thinking)
        }
        "PreToolUse" => Action::Set(State::Working),
        "PermissionRequest" if ev.plan => Action::Set(State::PlanReady),
        "PermissionRequest" | "Elicitation" => Action::Set(State::NeedsInput),
        "Notification" => match ev.notification_type.as_deref() {
            Some(
                "permission_prompt"
                | "elicitation_dialog"
                | "elicitation_url_dialog"
                | "agent_needs_input"
                // Gemini CLI's only notification type.
                | "ToolPermission",
            ) => Action::Set(State::NeedsInput),
            Some("idle_prompt") if cfg.idle_prompt_needs_input => Action::Set(State::NeedsInput),
            _ => Action::Touch,
        },
        "Stop" => Action::Set(State::Done),
        "StopFailure" if ev.rate_limited => Action::Set(State::RateLimited),
        "StopFailure" => Action::Set(State::Error),
        // A subagent's compaction does not hold up the session.
        "PreCompact" | "PostCompact" if ev.agent_id.is_some() => Action::Touch,
        "PreCompact" => Action::Set(State::Compacting),
        "PostCompact" => Action::Compacted,
        "Interrupt" => Action::Set(State::Idle),
        "SessionEnd" => Action::Remove,
        // Gemini CLI: its own names for prompt, tool and turn end; the rest
        // (SessionStart, Notification, SessionEnd) it shares with Claude Code.
        // `PreInvocation` is Antigravity's "before the model is called".
        "BeforeAgent" | "AfterTool" | "PreInvocation" => Action::Set(State::Thinking),
        "BeforeTool" => Action::Set(State::Working),
        "AfterAgent" => Action::Set(State::Done),
        // A Droid subagent is a session of its own, which ends here.
        "SubagentStop" if ev.agent == Some(crate::Agent::Droid) => Action::Remove,
        "SubagentStart" => Action::Start,
        // Only ends the subagent; for the session itself it is a sign of life.
        "SubagentStop" => Action::Touch,
        // OpenCode, as named by our plugin (`opencode.js`): event type, plus
        // the status for `session.status`.
        "opencode.session.created" => Action::Start,
        "opencode.session.status.busy"
        | "opencode.session.status.retry"
        | "opencode.tool.execute.after"
        | "opencode.permission.replied" => Action::Set(State::Thinking),
        "opencode.tool.execute.before" => Action::Set(State::Working),
        "opencode.permission.asked" => Action::Set(State::NeedsInput),
        "opencode.session.idle" | "opencode.session.status.idle" => Action::Set(State::Done),
        "opencode.session.error" => Action::Set(State::Error),
        "opencode.session.deleted" => Action::Remove,
        // Pi, as named by our extension (`pi.ts`).
        "pi.session_start" => Action::Start,
        "pi.agent_start" | "pi.tool_execution_end" | "pi.ui_prompt_end" => {
            Action::Set(State::Thinking)
        }
        "pi.tool_execution_start" => Action::Set(State::Working),
        "pi.ui_prompt_start" => Action::Set(State::NeedsInput),
        "pi.agent_settled" => Action::Set(State::Done),
        "pi.agent_aborted" | "pi.idle" => Action::Set(State::Idle),
        "pi.session_shutdown" => Action::Remove,
        // Cursor desktop, prefixed by the intake: passive events only.
        "cursor.sessionStart" => Action::Start,
        "cursor.postToolUse" | "cursor.afterAgentThought" => Action::Set(State::Thinking),
        "cursor.stop" => Action::Set(State::Done),
        "cursor.sessionEnd" => Action::Remove,
        // GitHub Copilot CLI: its event names, prefixed by the intake.
        "copilot.sessionStart" | "copilot.subagentStart" => Action::Start,
        "copilot.userPromptSubmitted" | "copilot.postToolUse" | "copilot.postToolUseFailure" => {
            Action::Set(State::Thinking)
        }
        "copilot.preToolUse" => Action::Set(State::Working),
        "copilot.permissionRequest" => Action::Set(State::NeedsInput),
        "copilot.notification" => match ev.notification_type.as_deref() {
            Some("permission_prompt") => Action::Set(State::NeedsInput),
            _ => Action::Touch,
        },
        "copilot.agentStop" => Action::Set(State::Done),
        "copilot.errorOccurred" => Action::Set(State::Error),
        "copilot.subagentStop" => Action::Touch,
        "copilot.sessionEnd" => Action::Remove,
        _ => return None,
    })
}

#[derive(Debug, Default)]
pub struct Registry {
    cfg: SessionConfig,
    sessions: BTreeMap<String, Session>,
    /// The user is away from the PC (`set_user_idle`). False until told
    /// otherwise, so a system that cannot tell behaves as before.
    away: bool,
    /// When the user last came back from being away.
    back_at: Option<Instant>,
    /// The outputs are dark (pause, quiet hours): nobody can see `done`, so
    /// it fades after its hold time as usual.
    pub(crate) dark: bool,
}

impl Registry {
    pub fn new(cfg: SessionConfig) -> Self {
        Self {
            cfg,
            ..Self::default()
        }
    }

    pub fn set_config(&mut self, cfg: SessionConfig) {
        self.cfg = cfg;
    }

    pub fn sessions(&self) -> impl Iterator<Item = (&str, &Session)> {
        self.sessions.iter().map(|(id, s)| (id.as_str(), s))
    }

    pub fn get(&self, session_id: &str) -> Option<&Session> {
        self.sessions.get(session_id)
    }

    /// Apply one hook event. A session is created by its first event of any
    /// kind: one that was open before sessionglow started sends no `SessionStart`.
    pub fn apply(&mut self, ev: &HookEvent, now: Instant) {
        let Some(action) = action_for(ev, &self.cfg) else {
            return;
        };
        let target = match action {
            Action::Remove => {
                self.sessions.remove(&ev.session_id);
                return;
            }
            Action::Touch => {
                if let Some(s) = self.sessions.get_mut(&ev.session_id) {
                    s.last_seen = now;
                    if ev.hook_event_name.ends_with("ubagentStop")
                        && let Some(id) = &ev.agent_id
                    {
                        s.subagents.remove(id);
                        s.asking.remove(&ev.agent_id);
                    }
                }
                return;
            }
            Action::Compacted => {
                if let Some(s) = self.sessions.get_mut(&ev.session_id) {
                    s.last_seen = now;
                    s.compacted(now);
                }
                return;
            }
            Action::Start => None,
            Action::Set(state) => Some(state),
        };
        let s = self
            .sessions
            .entry(ev.session_id.clone())
            .or_insert_with(|| Session::new(ev.agent, now));
        s.last_seen = now;
        // A tool that also runs Claude Code's hooks reports twice under one
        // session id: the name its own connector gives wins, and stays.
        if s.agent.is_none() {
            s.agent = ev.agent;
        }
        if ev.cwd.is_some() && ev.cwd != s.cwd {
            s.cwd.clone_from(&ev.cwd);
            s.home = ev.cwd.as_deref().and_then(locate);
        }
        // The reminder that a prompt is open says less than what we know.
        let target = target
            .filter(|_| !(s.state == State::PlanReady && ev.hook_event_name == "Notification"));
        if let Some(state) = target {
            if !state.waits_for_user() {
                s.asking.remove(&ev.agent_id);
            } else if !ev.hook_event_name.ends_with("otification") {
                s.asking.insert(ev.agent_id.clone());
            }
            // Another agent's tools do not answer an open prompt; a new turn does.
            // shortcut: parallel tools of the asking agent itself look like the answer,
            // telling them apart needs one more payload field (`tool_use_id`).
            let still_open = state.is_busy()
                && !s.asking.is_empty()
                && !ev.hook_event_name.to_lowercase().contains("userprompt");
            if !still_open {
                s.set(state, now);
            }
        }
        if let Some(id) = &ev.agent_id {
            let sub = s.subagents.entry(id.clone()).or_insert(Subagent {
                // A label only: cut to a sane length, it comes from outside.
                name: ev.agent_type.as_ref().map(|n| n.chars().take(40).collect()),
                state: State::Thinking,
                since: now,
                last_seen: now,
            });
            sub.last_seen = now;
            if let Some(state) = target
                && sub.state != state
            {
                sub.state = state;
                sub.since = now;
            }
        }
    }

    /// Only for sessions known from their hooks: the usage mod alone does
    /// not make one.
    pub fn set_context(&mut self, session_id: &str, percent: u8) {
        if let Some(s) = self.sessions.get_mut(session_id) {
            s.context = Some(percent);
        }
    }

    /// How long the PC has had no keyboard or mouse input. Only the duration
    /// is known, never what was typed or clicked.
    pub fn set_user_idle(&mut self, idle: Duration, now: Instant) {
        let away = idle >= AWAY_AFTER;
        if self.away && !away {
            self.back_at = Some(now);
        }
        self.away = away;
    }

    /// The user looked at sessionglow itself (window, tray): with
    /// `done_until_seen`, every `done` has been seen.
    pub fn seen(&mut self, now: Instant) {
        if self.cfg.done_until_seen {
            for s in self
                .sessions
                .values_mut()
                .filter(|s| s.state == State::Done)
            {
                s.set(State::Idle, now);
            }
        }
    }

    /// Has a `done` that began at `since` been up long enough? Normally the
    /// hold time. With `done_until_seen` the hold time only runs while the
    /// user is at the PC, starting over when they come back, up to the limit.
    fn done_is_over(&self, since: Instant, now: Instant) -> bool {
        let cfg = &self.cfg;
        let held = |from: Instant| now.saturating_duration_since(from) >= cfg.done_decay;
        if !cfg.done_until_seen || self.dark {
            return held(since);
        }
        let seen = !self.away && held(self.back_at.map_or(since, |back| back.max(since)));
        seen || now.saturating_duration_since(since) >= cfg.done_limit
    }

    /// Time-based rules: `done` decays to `idle`, silent sessions are dropped.
    pub fn tick(&mut self, now: Instant) {
        let over: Vec<bool> = self
            .sessions
            .values()
            .map(|s| s.state == State::Done && self.done_is_over(s.since, now))
            .collect();
        let cfg = &self.cfg;
        for (s, over) in self.sessions.values_mut().zip(over) {
            if over {
                s.set(State::Idle, now);
            }
            if now.saturating_duration_since(s.since) >= COMPACTING_LIMIT {
                s.compacted(now);
            }
        }
        // A `done` still waiting to be seen is kept: its limit ends it, not silence.
        self.sessions.retain(|_, s| {
            let limit = if s.state.waits_for_user() {
                cfg.stale_after.max(WAITING_LIMIT)
            } else {
                cfg.stale_after
            };
            s.state == State::Done && cfg.done_until_seen
                || now.saturating_duration_since(s.last_seen) < limit
        });
        for s in self.sessions.values_mut() {
            // A subagent whose stop event never came.
            s.subagents
                .retain(|_, sub| now.saturating_duration_since(sub.last_seen) < cfg.stale_after);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            serde_json::from_str::<HookEvent>(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/",
                $name,
                ".json"
            )))
            .expect(concat!("fixture ", $name))
        };
    }

    fn state(r: &Registry) -> Option<State> {
        r.get("abc123").map(|s| s.state)
    }

    #[test]
    fn full_turn_follows_the_mapping_table() {
        let mut r = Registry::default();
        let t = Instant::now();
        let steps = [
            (fixture!("session_start"), State::Idle),
            (fixture!("user_prompt_submit"), State::Thinking),
            (fixture!("pre_tool_use"), State::Working),
            (fixture!("permission_request"), State::NeedsInput),
            (
                fixture!("notification_permission_prompt"),
                State::NeedsInput,
            ),
            // Permission granted: the tool ran, so the prompt is gone.
            (fixture!("post_tool_use"), State::Thinking),
            (fixture!("pre_tool_use_subagent"), State::Working),
            (fixture!("elicitation"), State::NeedsInput),
            (fixture!("stop"), State::Done),
            (fixture!("stop_failure"), State::Error),
            (fixture!("stop_failure_rate_limit"), State::RateLimited),
            (fixture!("permission_request_plan"), State::PlanReady),
            // The reminder six seconds later does not turn it into a question.
            (fixture!("notification_permission_prompt"), State::PlanReady),
            (fixture!("post_tool_use"), State::Thinking),
            (fixture!("interrupt"), State::Idle),
        ];
        for (ev, want) in steps {
            r.apply(&ev, t);
            assert_eq!(state(&r), Some(want), "after {}", ev.hook_event_name);
        }
        r.apply(&fixture!("session_end"), t);
        assert_eq!(state(&r), None);
    }

    #[test]
    fn compaction_returns_to_what_it_interrupted() {
        let (pre, post) = (fixture!("pre_compact"), fixture!("post_compact"));
        let t = Instant::now();
        let mut r = Registry::default();
        // In the middle of a turn: the turn goes on.
        r.apply(&fixture!("pre_tool_use"), t);
        r.apply(&pre, t);
        assert_eq!(state(&r), Some(State::Compacting));
        r.apply(&post, t);
        assert_eq!(state(&r), Some(State::Thinking));
        // Asked for by hand after a turn: nothing runs afterwards.
        r.apply(&fixture!("stop"), t);
        r.apply(&pre, t);
        r.apply(&post, t);
        assert_eq!(state(&r), Some(State::Idle));
        // An end without a start changes nothing.
        r.apply(&fixture!("permission_request"), t);
        r.apply(&post, t);
        assert_eq!(state(&r), Some(State::NeedsInput));
        // The end never came.
        r.apply(&pre, t);
        r.tick(t + COMPACTING_LIMIT);
        assert_eq!(state(&r), Some(State::Idle));
        // A subagent's compaction is not the session's.
        r.apply(&fixture!("pre_tool_use"), t);
        r.apply(
            &HookEvent {
                agent_id: Some("sub".into()),
                ..pre
            },
            t,
        );
        assert_eq!(state(&r), Some(State::Working));
    }

    #[test]
    fn an_open_approval_outlasts_the_tools_of_other_agents() {
        let t = Instant::now();
        let by = |id: Option<&str>, ev: HookEvent| HookEvent {
            agent_id: id.map(str::to_owned),
            ..ev
        };
        let ask = |id| by(id, fixture!("permission_request"));
        let ran = |id| by(id, fixture!("post_tool_use"));
        let run = |events: &[HookEvent]| {
            let mut r = Registry::default();
            events.iter().for_each(|ev| r.apply(ev, t));
            state(&r).unwrap()
        };
        let (main, a, b) = (None, Some("a"), Some("b"));
        assert_eq!(run(&[ask(main), ran(a)]), State::NeedsInput);
        assert_eq!(run(&[ask(main), ran(a), ran(main)]), State::Thinking);
        assert_eq!(run(&[ask(a), ran(main), ran(b)]), State::NeedsInput);
        // The reminder does not say whose prompt it is about.
        let reminder = || fixture!("notification_permission_prompt");
        assert_eq!(run(&[ask(a), reminder(), ran(a)]), State::Thinking);
        assert_eq!(run(&[reminder(), ran(a)]), State::Thinking);
        // Two open approvals: both must be answered.
        assert_eq!(run(&[ask(a), ask(b), ran(b)]), State::NeedsInput);
        assert_eq!(run(&[ask(a), ask(b), ran(b), ran(a)]), State::Thinking);
        // Nobody is left to answer for: the asker ended, or a new turn began.
        let ended = by(a, fixture!("pre_tool_use_subagent"));
        let ended = HookEvent {
            hook_event_name: "SubagentStop".into(),
            ..ended
        };
        assert_eq!(run(&[ask(a), ended, ran(main)]), State::Thinking);
        let prompt = fixture!("user_prompt_submit");
        assert_eq!(run(&[ask(a), prompt]), State::Thinking);
        assert_eq!(run(&[ask(a), fixture!("stop")]), State::Done);
    }

    #[test]
    fn a_waiting_session_outlasts_the_stale_time_but_not_the_waiting_limit() {
        let t = Instant::now();
        for asked in [
            fixture!("permission_request"),
            fixture!("permission_request_plan"),
        ] {
            let mut r = Registry::default();
            r.apply(&asked, t);
            r.tick(t + WAITING_LIMIT - Duration::from_secs(1));
            assert!(state(&r).is_some_and(State::waits_for_user));
            r.tick(t + WAITING_LIMIT);
            assert_eq!(state(&r), None, "its agent is gone");
        }
    }

    #[test]
    fn odd_values_in_the_compared_fields_are_accepted() {
        let ev: HookEvent = serde_json::from_str(
            r#"{ "session_id": "a", "hook_event_name": "Stop", "tool_name": null, "error": { "message": "x" } }"#,
        )
        .unwrap();
        assert!(!ev.plan && !ev.rate_limited);
    }

    #[test]
    fn session_is_created_by_any_first_event() {
        let mut r = Registry::default();
        r.apply(&fixture!("pre_tool_use"), Instant::now());
        assert_eq!(state(&r), Some(State::Working));
    }

    #[test]
    fn session_start_does_not_reset_a_busy_session() {
        let mut r = Registry::default();
        let t = Instant::now();
        r.apply(&fixture!("pre_tool_use"), t);
        r.apply(&fixture!("session_start"), t);
        assert_eq!(state(&r), Some(State::Working));
    }

    #[test]
    fn idle_prompt_is_neutral_by_default_and_configurable() {
        let t = Instant::now();
        let mut r = Registry::default();
        r.apply(&fixture!("session_start"), t);
        r.apply(&fixture!("notification_idle_prompt"), t);
        assert_eq!(state(&r), Some(State::Idle));

        let mut r = Registry::new(SessionConfig {
            idle_prompt_needs_input: true,
            ..Default::default()
        });
        r.apply(&fixture!("notification_idle_prompt"), t);
        assert_eq!(state(&r), Some(State::NeedsInput));
    }

    #[test]
    fn unrelated_events_do_not_create_sessions() {
        let mut r = Registry::default();
        let t = Instant::now();
        r.apply(&fixture!("notification_auth_success"), t);
        let mut other = fixture!("stop");
        other.hook_event_name = "InstructionsLoaded".into();
        r.apply(&other, t);
        assert_eq!(r.sessions().count(), 0);
    }

    #[test]
    fn codex_and_opencode_events_follow_the_mapping_table() {
        let mut r = Registry::default();
        let t = Instant::now();
        // Codex sends Claude Code's event names; extra fields are ignored.
        let codex = fixture!("codex_pre_tool_use");
        r.apply(&codex, t);
        assert_eq!(r.get(&codex.session_id).unwrap().state, State::Working);

        let asked = fixture!("opencode_permission_asked");
        let id = asked.session_id.clone();
        let step = |name: &str, r: &mut Registry| {
            let ev = HookEvent {
                hook_event_name: format!("opencode.{name}"),
                ..asked.clone()
            };
            r.apply(&ev, t);
            r.get(&id).map(|s| s.state)
        };
        assert_eq!(step("session.created", &mut r), Some(State::Idle));
        assert_eq!(step("session.status.busy", &mut r), Some(State::Thinking));
        assert_eq!(step("tool.execute.before", &mut r), Some(State::Working));
        assert_eq!(step("permission.asked", &mut r), Some(State::NeedsInput));
        assert_eq!(step("permission.replied", &mut r), Some(State::Thinking));
        assert_eq!(step("tool.execute.after", &mut r), Some(State::Thinking));
        assert_eq!(step("message.part.updated", &mut r), Some(State::Thinking));
        assert_eq!(step("session.error", &mut r), Some(State::Error));
        assert_eq!(step("session.idle", &mut r), Some(State::Done));
        assert_eq!(step("session.deleted", &mut r), None);

        // Gemini CLI: Claude Code's payload shape, its own event names.
        let gemini = fixture!("gemini_before_tool");
        let gid = gemini.session_id.clone();
        r.apply(&gemini, t);
        assert_eq!(r.get(&gid).unwrap().state, State::Working);
        let mut g = |name: &str, kind: Option<&str>| {
            let ev = HookEvent {
                hook_event_name: name.into(),
                notification_type: kind.map(str::to_owned),
                ..gemini.clone()
            };
            r.apply(&ev, t);
            r.get(&gid).map(|s| s.state)
        };
        assert_eq!(g("AfterTool", None), Some(State::Thinking));
        assert_eq!(
            g("Notification", Some("ToolPermission")),
            Some(State::NeedsInput)
        );
        assert_eq!(g("BeforeAgent", None), Some(State::Thinking));
        assert_eq!(g("PreToolUse", None), Some(State::Working));
        // Antigravity: Claude Code's names plus this one.
        assert_eq!(g("PreInvocation", None), Some(State::Thinking));
        assert_eq!(g("AfterAgent", None), Some(State::Done));
        assert_eq!(g("SessionEnd", None), None);

        // Kiro CLI: Claude Code's payload shape and event names.
        let kiro = fixture!("kiro_permission_request");
        let kid = kiro.session_id.clone();
        let mut k = |name: &str| {
            let ev = HookEvent {
                hook_event_name: name.into(),
                ..kiro.clone()
            };
            r.apply(&ev, t);
            r.get(&kid).map(|s| s.state)
        };
        assert_eq!(k("SessionStart"), Some(State::Idle));
        assert_eq!(k("UserPromptSubmit"), Some(State::Thinking));
        assert_eq!(k("PreToolUse"), Some(State::Working));
        assert_eq!(k("PermissionRequest"), Some(State::NeedsInput));
        assert_eq!(k("PostToolUse"), Some(State::Thinking));
        assert_eq!(k("SubagentStop"), Some(State::Thinking));
        assert_eq!(k("Stop"), Some(State::Done));
        assert_eq!(k("SessionEnd"), None);

        // Droid: Claude Code's names; needs input through Notification, and
        // a subagent's session ends with SubagentStop.
        let droid = HookEvent {
            agent: Some(crate::Agent::Droid),
            ..fixture!("droid_notification")
        };
        let did = droid.session_id.clone();
        r.apply(&droid, t);
        assert_eq!(r.get(&did).unwrap().state, State::NeedsInput);
        let stop = HookEvent {
            hook_event_name: "SubagentStop".into(),
            ..droid.clone()
        };
        r.apply(&stop, t);
        assert!(r.get(&did).is_none());

        // Qwen Code: Claude Code's payload and names, error state included.
        let qwen = fixture!("qwen_stop_failure");
        r.apply(&qwen, t);
        assert_eq!(r.get(&qwen.session_id).unwrap().state, State::Error);

        // Pi: named by our extension.
        let pi = fixture!("pi_tool_execution_start");
        let pid = pi.session_id.clone();
        r.apply(&pi, t);
        assert_eq!(r.get(&pid).unwrap().state, State::Working);
        let mut p = |name: &str| {
            let ev = HookEvent {
                hook_event_name: format!("pi.{name}"),
                ..pi.clone()
            };
            r.apply(&ev, t);
            r.get(&pid).map(|s| s.state)
        };
        assert_eq!(p("tool_execution_end"), Some(State::Thinking));
        assert_eq!(p("ui_prompt_start"), Some(State::NeedsInput));
        assert_eq!(p("ui_prompt_end"), Some(State::Thinking));
        assert_eq!(p("agent_settled"), Some(State::Done));
        assert_eq!(p("session_start"), Some(State::Done));
        assert_eq!(p("agent_start"), Some(State::Thinking));
        assert_eq!(p("agent_aborted"), Some(State::Idle));
        assert_eq!(p("message_update"), Some(State::Idle));
        assert_eq!(p("session_shutdown"), None);

        // Copilot CLI events arrive prefixed by the intake.
        let mut copilot = |name: &str| {
            let ev = HookEvent {
                hook_event_name: format!("copilot.{name}"),
                ..asked.clone()
            };
            r.apply(&ev, t);
            r.get(&id).map(|s| s.state)
        };
        assert_eq!(copilot("userPromptSubmitted"), Some(State::Thinking));
        assert_eq!(copilot("preToolUse"), Some(State::Working));
        assert_eq!(copilot("permissionRequest"), Some(State::NeedsInput));
        assert_eq!(copilot("errorOccurred"), Some(State::Error));
        assert_eq!(copilot("agentStop"), Some(State::Done));
        assert_eq!(copilot("sessionEnd"), None);

        // Cursor desktop events arrive prefixed by the intake too.
        let mut cursor = |name: &str| {
            let ev = HookEvent {
                hook_event_name: format!("cursor.{name}"),
                ..asked.clone()
            };
            r.apply(&ev, t);
            r.get(&id).map(|s| s.state)
        };
        assert_eq!(cursor("sessionStart"), Some(State::Idle));
        assert_eq!(cursor("afterAgentThought"), Some(State::Thinking));
        assert_eq!(cursor("stop"), Some(State::Done));
        assert_eq!(cursor("postToolUse"), Some(State::Thinking));
        assert_eq!(cursor("sessionEnd"), None);
        // Never registered, and not mapped either.
        assert_eq!(cursor("preToolUse"), None);
    }

    /// Grok Build CLI and Cursor also run Claude Code's hooks: the same
    /// session then arrives with and without an agent name.
    #[test]
    fn a_session_reported_twice_is_one_session_with_one_label() {
        let mut r = Registry::default();
        let t = Instant::now();
        let unnamed = fixture!("pre_tool_use");
        let named = |agent| HookEvent {
            agent: Some(agent),
            ..unnamed.clone()
        };
        r.apply(&unnamed, t);
        assert_eq!(r.get("abc123").unwrap().agent, None);
        r.apply(&named(crate::Agent::Grok), t);
        r.apply(&unnamed, t);
        r.apply(&named(crate::Agent::Codex), t);
        assert_eq!(r.sessions().count(), 1);
        assert_eq!(r.get("abc123").unwrap().agent, Some(crate::Agent::Grok));
    }

    #[test]
    fn subagents_are_tracked_inside_their_session() {
        let mut r = Registry::default();
        let t = Instant::now();
        let subs = |r: &Registry| -> Vec<State> {
            let s = r.get("abc123").unwrap();
            s.subagents.values().map(|sub| sub.state).collect()
        };
        r.apply(&fixture!("user_prompt_submit"), t);
        assert!(subs(&r).is_empty());

        let tool = fixture!("pre_tool_use_subagent");
        r.apply(&tool, t);
        assert_eq!(subs(&r), [State::Working]);
        let named = r.get("abc123").unwrap().subagents.values().next().unwrap();
        assert_eq!(named.name.as_deref(), Some("Explore"));
        // Subagent activity still counts for the session.
        assert_eq!(state(&r), Some(State::Working));

        let mut other = tool.clone();
        other.agent_id = Some("agent-2".into());
        other.hook_event_name = "SubagentStart".into();
        r.apply(&other, t);
        assert_eq!(subs(&r).len(), 2);

        let mut stop = tool.clone();
        stop.hook_event_name = "SubagentStop".into();
        r.apply(&stop, t);
        assert_eq!(subs(&r), [State::Thinking]);
        assert_eq!(
            state(&r),
            Some(State::Working),
            "SubagentStop leaves the session alone"
        );

        r.apply(&fixture!("stop"), t);
        assert!(subs(&r).is_empty(), "the turn's end clears its subagents");
    }

    #[test]
    fn history_records_each_state_once_and_is_capped() {
        let mut r = Registry::default();
        let t = Instant::now();
        r.apply(&fixture!("user_prompt_submit"), t);
        r.apply(&fixture!("pre_tool_use"), t);
        r.apply(&fixture!("pre_tool_use"), t);
        let states: Vec<State> = r
            .get("abc123")
            .unwrap()
            .history
            .iter()
            .map(|h| h.1)
            .collect();
        assert_eq!(states, [State::Idle, State::Thinking, State::Working]);

        for _ in 0..HISTORY {
            r.apply(&fixture!("post_tool_use"), t);
            r.apply(&fixture!("pre_tool_use"), t);
        }
        let s = r.get("abc123").unwrap();
        assert_eq!(s.history.len(), HISTORY);
        assert_eq!(s.history.back().unwrap().1, s.state);
    }

    #[test]
    fn done_decays_to_idle() {
        let mut r = Registry::default();
        let t = Instant::now();
        r.apply(&fixture!("stop"), t);
        r.tick(t + Duration::from_secs(29));
        assert_eq!(state(&r), Some(State::Done));
        r.tick(t + Duration::from_secs(30));
        assert_eq!(state(&r), Some(State::Idle));
    }

    fn until_seen() -> Registry {
        Registry::new(SessionConfig {
            done_until_seen: true,
            ..Default::default()
        })
    }

    #[test]
    fn done_until_seen_fades_as_usual_while_the_user_is_at_the_pc() {
        let mut r = until_seen();
        let t = Instant::now();
        let s = Duration::from_secs;
        r.set_user_idle(s(3), t);
        r.apply(&fixture!("stop"), t);
        r.tick(t + s(29));
        assert_eq!(state(&r), Some(State::Done));
        r.tick(t + s(30));
        assert_eq!(state(&r), Some(State::Idle));
    }

    #[test]
    fn done_until_seen_waits_for_the_user_to_come_back() {
        let mut r = until_seen();
        let t = Instant::now();
        let s = Duration::from_secs;
        r.apply(&fixture!("stop"), t);
        r.set_user_idle(s(90), t + s(1)); // away
        r.tick(t + s(40 * 60)); // longer than hold and stale time: still lit
        assert_eq!(state(&r), Some(State::Done));

        r.set_user_idle(s(0), t + s(41 * 60)); // back: the hold time starts now
        r.tick(t + s(41 * 60 + 29));
        assert_eq!(state(&r), Some(State::Done));
        r.tick(t + s(41 * 60 + 30)); // seen, and silent since the stop: forgotten
        assert_eq!(state(&r), None);
    }

    #[test]
    fn done_until_seen_ends_at_the_limit_on_a_new_event_or_when_looked_at() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let away = || {
            let mut r = until_seen();
            r.set_user_idle(s(600), t);
            r.apply(&fixture!("stop"), t);
            r
        };
        let mut r = away();
        r.tick(t + s(60 * 60 - 1));
        assert_eq!(state(&r), Some(State::Done));
        r.tick(t + s(60 * 60));
        assert_eq!(state(&r), None);

        let mut r = away();
        r.apply(&fixture!("user_prompt_submit"), t + s(300));
        assert_eq!(state(&r), Some(State::Thinking));

        let mut r = away();
        r.seen(t + s(300));
        assert_eq!(state(&r), Some(State::Idle));

        // Dark outputs (pause, quiet hours): the plain hold time applies.
        let mut r = away();
        r.dark = true;
        r.tick(t + s(30));
        assert_eq!(state(&r), Some(State::Idle));

        // Off by default: looking at the window ends nothing early.
        let mut r = Registry::default();
        r.apply(&fixture!("stop"), t);
        r.seen(t + s(1));
        assert_eq!(state(&r), Some(State::Done));
    }

    #[test]
    fn silent_session_is_dropped_and_events_keep_it_alive() {
        let mut r = Registry::default();
        let t = Instant::now();
        let min = Duration::from_secs(60);
        r.apply(&fixture!("pre_tool_use"), t);
        // An ignored notification still counts as a sign of life.
        r.apply(&fixture!("notification_auth_success"), t + 20 * min);
        r.tick(t + 40 * min);
        assert_eq!(state(&r), Some(State::Working));
        r.tick(t + 50 * min);
        assert_eq!(state(&r), None);
    }

    #[test]
    fn project_name_handles_both_separators() {
        let mut r = Registry::default();
        let t = Instant::now();
        r.apply(&fixture!("pre_tool_use"), t);
        r.apply(&fixture!("windows_pre_tool_use"), t);
        assert_eq!(r.get("abc123").unwrap().project(), "my-project");
        assert_eq!(r.get("win456").unwrap().project(), "shop");
    }

    /// A session that moved into a subfolder, and one in a linked worktree,
    /// belong to the repository's project; an unrelated folder does not.
    #[test]
    fn sessions_of_one_repository_share_project_and_group() {
        let base = std::env::temp_dir().join(format!("sessionglow-home-{}", std::process::id()));
        let shop = base.join("shop");
        let worktree = shop.join(".claude").join("worktrees").join("fix-login");
        std::fs::create_dir_all(shop.join(".git")).unwrap();
        std::fs::create_dir_all(shop.join("src").join("lib")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(base.join("notes")).unwrap();
        std::fs::write(
            worktree.join(".git"),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/worktree_dot_git"
            )),
        )
        .unwrap();

        let mut r = Registry::default();
        let t = Instant::now();
        let mut open = |id: &str, cwd: std::path::PathBuf| {
            let ev = HookEvent {
                session_id: id.into(),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                ..fixture!("pre_tool_use")
            };
            r.apply(&ev, t);
            let s = r.get(id).unwrap();
            let worktree = s.home.as_ref().and_then(|h| h.worktree.clone());
            (s.project().to_owned(), s.group(id), worktree)
        };
        let main = open("main", shop.clone());
        assert_eq!((main.0.as_str(), &main.2), ("shop", &None));
        // The same session after `cd src/lib`: still "shop", not "lib".
        assert_eq!(open("main", shop.join("src").join("lib")), main);
        assert_eq!(open("second", shop.clone()), main);
        let linked = open("linked", worktree.join("src"));
        assert_eq!(
            linked,
            ("shop".into(), main.1.clone(), Some("fix-login".into()))
        );
        let notes = open("notes", base.join("notes"));
        assert_eq!((notes.0.as_str(), &notes.2), ("notes", &None));
        assert_ne!(notes.1, main.1);
        std::fs::remove_dir_all(&base).unwrap();

        // No folder at all: every session is its own group.
        let s = Session::new(None, t);
        assert_ne!(s.group("a"), s.group("b"));
    }

    #[test]
    fn payload_without_required_fields_is_rejected() {
        assert!(serde_json::from_str::<HookEvent>(r#"{"hook_event_name":"Stop"}"#).is_err());
    }
}

//! Ties registry, aggregator and sinks together.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::aggregate::{aggregate, in_folder, waiting_since};
use crate::config::Escalation;
use crate::session::{HookEvent, Registry, SessionConfig, State};
use crate::sink::Sink;
use crate::usage::{self, Gauge, Report, Usage};

/// One output and the sessions it follows.
pub struct Output {
    /// `None`: all sessions. `Some(folder)`: only sessions in that folder.
    scope: Option<String>,
    sink: Box<dyn Sink>,
    /// What this sink currently shows; it is only called when this changes.
    shown: State,
    changed_at: Option<Instant>,
    /// The escalation step the sink was last told (`Sink::escalate`).
    level: u8,
}

impl Output {
    /// An output that follows every session.
    pub fn all(sink: impl Sink + 'static) -> Self {
        Self::scoped(None, sink)
    }

    pub fn scoped(scope: Option<String>, sink: impl Sink + 'static) -> Self {
        Self {
            scope,
            sink: Box::new(sink),
            shown: State::Idle,
            changed_at: None,
            level: 0,
        }
    }

    fn show(&mut self, state: State, now: Instant, min_dwell: Duration) {
        if state == self.shown {
            return; // PreToolUse is frequent: no change, no sink call.
        }
        // Tool calls flip thinking and working quickly: hold each for a moment.
        // The next tick (within a second) applies whatever is current by then.
        let flicker = matches!(
            (self.shown, state),
            (State::Thinking, State::Working) | (State::Working, State::Thinking)
        );
        let settled = |at: Instant| now.saturating_duration_since(at) >= min_dwell;
        if flicker && !self.changed_at.is_none_or(settled) {
            return;
        }
        self.changed_at = Some(now);
        self.shown = state;
        self.level = 0; // a new state starts without escalation
        match state {
            State::Idle => self.sink.restore(),
            s => self.sink.apply(s),
        }
    }

    fn escalate(&mut self, level: u8) {
        if level != self.level {
            self.level = level;
            self.sink.escalate(level);
        }
    }
}

pub struct Daemon {
    registry: Registry,
    outputs: Vec<Output>,
    paused: bool,
    min_dwell: Duration,
    /// Quiet hours as minutes of the day, start and end; `None` when off.
    quiet_hours: Option<(u32, u32)>,
    quiet: bool,
    /// "Preview on lamps": show this state until the deadline, whatever the sessions say.
    preview: Option<(State, Instant)>,
    last_event: Option<Instant>,
    escalation: Escalation,
    usage: Option<Usage>,
    /// Where the limits outlive a restart, if anywhere.
    usage_file: Option<PathBuf>,
}

/// What `/status` and the session list expose: folder name and state only.
#[derive(Debug, Serialize)]
pub struct Status {
    pub state: State,
    pub paused: bool,
    /// Inside quiet hours right now: outputs are idle.
    pub quiet: bool,
    pub sessions: Vec<SessionView>,
    pub last_event_seconds: Option<u64>,
    /// How long the longest-waiting session has needed input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_seconds: Option<u64>,
    /// The escalation step that wait has reached: 0 (none), 1 or 2.
    pub escalation: u8,
    /// Absent until Claude Code has reported limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<UsageView>,
}

/// How much of the account's limits is used.
#[derive(Debug, Serialize)]
pub struct UsageView {
    pub five_hour: Option<Gauge>,
    pub seven_day: Option<Gauge>,
    pub seconds_ago: u64,
}

#[derive(Debug, Serialize)]
pub struct SessionView {
    /// Absent for Claude Code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<crate::Agent>,
    pub project: String,
    /// Same for all sessions of one project (same repository or folder).
    pub group: String,
    /// The worktree's folder name, for a session in a linked git worktree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    pub state: State,
    /// How long the session has been in this state.
    pub seconds: u64,
    /// State changes, oldest first: the state and how long ago it began.
    pub history: Vec<Span>,
    pub subagents: Vec<SubagentView>,
    /// How full the context is, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u8>,
}

#[derive(Debug, Serialize)]
pub struct Span {
    pub state: State,
    pub seconds_ago: u64,
}

#[derive(Debug, Serialize)]
pub struct SubagentView {
    /// Absent when the agent did not name its kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub state: State,
    pub seconds: u64,
}

impl Daemon {
    pub fn new(cfg: SessionConfig, outputs: Vec<Output>) -> Self {
        Self {
            min_dwell: cfg.min_dwell,
            registry: Registry::new(cfg),
            outputs,
            paused: false,
            quiet_hours: None,
            quiet: false,
            preview: None,
            last_event: None,
            escalation: Escalation::default(),
            usage: None,
            usage_file: None,
        }
    }

    pub fn handle(&mut self, ev: &HookEvent, now: Instant) {
        self.last_event = Some(now);
        let state = |r: &Registry| r.get(&ev.session_id).map(|s| s.state);
        let before = state(&self.registry);
        self.registry.apply(ev, now);
        self.refresh(now);
        if let Some(after) = state(&self.registry).filter(|_| self.preview.is_none()) {
            self.glow(&ev.session_id, before.unwrap_or(State::Idle), after);
        }
    }

    /// Tell the outputs that follow this session about its new state. An output
    /// that waits for the user is not distracted by anything less.
    fn glow(&mut self, session_id: &str, before: State, after: State) {
        if after == State::Idle || after == before {
            return;
        }
        let cwd = self.registry.get(session_id).and_then(|s| s.cwd.as_deref());
        for output in &mut self.outputs {
            let follows = output.scope.as_deref().is_none_or(|f| in_folder(cwd, f));
            let calm = after.waits_for_user() || !output.shown.waits_for_user();
            if follows && calm && output.shown != State::Idle {
                output.sink.glow(after);
            }
        }
    }

    /// Figures from our mod in Claude Code. The outputs do not depend on them.
    pub fn report(&mut self, report: &Report) {
        if let Some(percent) = report.context() {
            self.registry.set_context(&report.session_id, percent);
        }
        if let Some(limits) = report.rate_limits {
            let usage = Usage {
                limits,
                at: usage::unix_now(),
            };
            self.usage = Some(usage);
            if let (Some(file), Ok(text)) = (&self.usage_file, serde_json::to_vec(&usage)) {
                let _ = crate::config::write_private(file, &text); // only a memory aid
            }
        }
    }

    /// Keep the limits in `file` from now on, starting with those in it.
    pub fn remember_usage(&mut self, file: PathBuf) {
        self.usage = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok());
        self.usage_file = Some(file);
    }

    /// The gauge was switched off.
    pub fn forget_usage(&mut self) {
        self.usage = None;
        if let Some(file) = &self.usage_file {
            let _ = std::fs::remove_file(file);
        }
    }

    pub fn tick(&mut self, now: Instant) {
        if let Some(idle) = crate::presence::user_idle() {
            self.set_user_idle(idle, now);
        }
        self.tick_at(now, crate::config::local_minute());
    }

    /// How long the PC has had no input; see `Registry::set_user_idle`.
    pub fn set_user_idle(&mut self, idle: Duration, now: Instant) {
        self.registry.set_user_idle(idle, now);
    }

    /// The user looked at sessionglow: a `done` kept until seen can go.
    pub fn seen(&mut self, now: Instant) {
        self.registry.seen(now);
        self.refresh(now);
    }

    /// Takes effect at the next tick (within a second).
    pub fn set_escalation(&mut self, escalation: Escalation) {
        self.escalation = escalation;
    }

    /// `tick` with the local time of day passed in, in minutes since midnight.
    pub fn tick_at(&mut self, now: Instant, minute_of_day: u32) {
        self.quiet = self.quiet_hours.is_some_and(|(start, end)| {
            if start <= end {
                (start..end).contains(&minute_of_day)
            } else {
                minute_of_day >= start || minute_of_day < end // over midnight
            }
        });
        self.registry.dark = self.paused || self.quiet;
        self.registry.tick(now);
        self.refresh(now);
    }

    /// While paused the outputs show idle; sessions are still tracked.
    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        self.paused = paused;
        self.refresh(now);
    }

    /// Takes effect at the next tick (within a second).
    pub fn set_quiet_hours(&mut self, window: Option<(u32, u32)>) {
        self.quiet_hours = window;
    }

    pub fn preview(&mut self, state: State, until: Instant, now: Instant) {
        self.preview = Some((state, until));
        self.refresh(now);
    }

    /// Swap the outputs, e.g. after a settings change; the new ones pick up
    /// the current state.
    ///
    /// Returns the old outputs. Drop them outside the daemon lock: a Hue sink
    /// restores its lamps on drop, which takes network time. To hand lamps from
    /// one Hue sink to another, first replace with none and drop, then install
    /// the new one, so the new snapshot is of restored lamps.
    #[must_use]
    pub fn replace_outputs(&mut self, outputs: Vec<Output>, now: Instant) -> Vec<Output> {
        let old = std::mem::replace(&mut self.outputs, outputs);
        self.refresh(now);
        old
    }

    /// More outputs beside the ones that run: lamps may take a while to answer,
    /// and nothing else should wait for them.
    pub fn add_outputs(&mut self, outputs: Vec<Output>, now: Instant) {
        self.outputs.extend(outputs);
        self.refresh(now);
    }

    pub fn set_session_config(&mut self, cfg: SessionConfig) {
        self.min_dwell = cfg.min_dwell;
        self.registry.set_config(cfg);
    }

    /// The state across all sessions, as shown by an unscoped output.
    pub fn shown(&self) -> State {
        self.target(None)
    }

    /// Hand the outputs back, e.g. on exit.
    pub fn shutdown(&mut self) {
        self.outputs
            .iter_mut()
            .for_each(|o| o.show(State::Idle, Instant::now(), Duration::ZERO));
    }

    pub fn status(&self, now: Instant) -> Status {
        let since = |t: Instant| now.saturating_duration_since(t).as_secs();
        Status {
            state: self.shown(),
            paused: self.paused,
            quiet: self.quiet,
            sessions: self
                .registry
                .sessions()
                .map(|(id, s)| SessionView {
                    agent: s.agent,
                    project: s.project().to_owned(),
                    group: s.group(id),
                    worktree: s.home.as_ref().and_then(|h| h.worktree.clone()),
                    state: s.state,
                    seconds: since(s.since),
                    history: s
                        .history
                        .iter()
                        .map(|&(at, state)| Span {
                            state,
                            seconds_ago: since(at),
                        })
                        .collect(),
                    subagents: s
                        .subagents
                        .values()
                        .map(|sub| SubagentView {
                            name: sub.name.clone(),
                            state: sub.state,
                            seconds: since(sub.since),
                        })
                        .collect(),
                    context: s.context,
                })
                .collect(),
            usage: self.usage.and_then(|u| {
                let unix_now = usage::unix_now();
                let five_hour = usage::gauge(u.limits.five_hour, unix_now);
                let seven_day = usage::gauge(u.limits.seven_day, unix_now);
                (five_hour.is_some() || seven_day.is_some()).then(|| UsageView {
                    five_hour,
                    seven_day,
                    seconds_ago: unix_now.saturating_sub(u.at),
                })
            }),
            last_event_seconds: self.last_event.map(since),
            waiting_seconds: waiting_since(&self.registry, None).map(since),
            escalation: self.level(None, now),
        }
    }

    fn target(&self, scope: Option<&str>) -> State {
        match self.preview {
            Some((state, _)) => state,
            None if self.paused || self.quiet => State::Idle,
            None => aggregate(&self.registry, scope),
        }
    }

    /// The escalation step for an output that follows `scope`: counted from
    /// its longest-waiting session, and only while that wait is what it shows.
    fn level(&self, scope: Option<&str>, now: Instant) -> u8 {
        if self.preview.is_some() || !self.target(scope).waits_for_user() {
            return 0;
        }
        waiting_since(&self.registry, scope).map_or(0, |since| self.escalation.level(since, now))
    }

    fn refresh(&mut self, now: Instant) {
        self.preview = self.preview.filter(|(_, until)| now < *until);
        for i in 0..self.outputs.len() {
            let scope = self.outputs[i].scope.as_deref();
            let (state, level) = (self.target(scope), self.level(scope, now));
            self.outputs[i].show(state, now, self.min_dwell);
            self.outputs[i].escalate(level);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Records every sink call; `None` is a restore.
    #[derive(Clone, Default)]
    pub(crate) struct Recorder(
        pub Arc<Mutex<Vec<Option<State>>>>,
        /// Every `escalate` call.
        pub Arc<Mutex<Vec<u8>>>,
        /// Every `glow` call.
        pub Arc<Mutex<Vec<State>>>,
    );

    impl Recorder {
        fn take(&self) -> Vec<Option<State>> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    impl Sink for Recorder {
        fn apply(&mut self, state: State) {
            self.0.lock().unwrap().push(Some(state));
        }
        fn restore(&mut self) {
            self.0.lock().unwrap().push(None);
        }
        fn escalate(&mut self, level: u8) {
            self.1.lock().unwrap().push(level);
        }
        fn glow(&mut self, state: State) {
            self.2.lock().unwrap().push(state);
        }
    }

    fn ev(session: &str, name: &str) -> HookEvent {
        HookEvent {
            session_id: session.into(),
            hook_event_name: name.into(),
            cwd: None,
            agent_id: None,
            agent_type: None,
            notification_type: None,
            ..Default::default()
        }
    }

    fn daemon() -> (Daemon, Recorder) {
        let rec = Recorder::default();
        let daemon = Daemon::new(SessionConfig::default(), vec![Output::all(rec.clone())]);
        (daemon, rec)
    }

    #[test]
    fn sinks_see_changes_only_and_restore_on_idle() {
        let (mut d, rec) = daemon();
        let t = Instant::now();
        d.handle(&ev("a", "UserPromptSubmit"), t);
        for _ in 0..5 {
            d.handle(&ev("a", "PreToolUse"), t);
        }
        d.handle(&ev("a", "Stop"), t);
        d.tick_at(t + Duration::from_secs(5), 0);
        d.tick_at(t + Duration::from_secs(31), 0);
        assert_eq!(
            rec.take(),
            [
                Some(State::Thinking),
                Some(State::Working),
                Some(State::Done),
                None
            ]
        );
    }

    #[test]
    fn added_outputs_join_the_running_ones() {
        let (mut d, first) = daemon();
        let t = Instant::now();
        d.handle(&ev("a", "PreToolUse"), t);
        let late = Recorder::default();
        d.add_outputs(vec![Output::all(late.clone())], t);
        assert_eq!(late.take(), [Some(State::Working)], "the current state");
        d.handle(&ev("a", "Stop"), t);
        assert_eq!(first.take(), [Some(State::Working), Some(State::Done)]);
        assert_eq!(late.take(), [Some(State::Done)]);
    }

    #[test]
    fn shutdown_restores_once() {
        let (mut d, rec) = daemon();
        d.handle(&ev("a", "PreToolUse"), Instant::now());
        d.shutdown();
        d.shutdown();
        assert_eq!(rec.take(), [Some(State::Working), None]);
    }

    #[test]
    fn pause_restores_and_resume_shows_the_current_state() {
        let (mut d, rec) = daemon();
        let t = Instant::now();
        d.handle(&ev("a", "PreToolUse"), t);
        d.set_paused(true, t);
        d.handle(&ev("a", "PermissionRequest"), t);
        assert_eq!(rec.take(), [Some(State::Working), None]);
        assert!(d.status(t).paused);
        d.set_paused(false, t);
        assert_eq!(rec.take(), [Some(State::NeedsInput)]);
    }

    #[test]
    fn preview_overrides_until_its_deadline() {
        let (mut d, rec) = daemon();
        let t = Instant::now();
        d.handle(&ev("a", "PreToolUse"), t);
        d.preview(State::Done, t + Duration::from_secs(4), t);
        d.tick_at(t + Duration::from_secs(3), 0);
        d.tick_at(t + Duration::from_secs(4), 0);
        assert_eq!(
            rec.take(),
            [
                Some(State::Working),
                Some(State::Done),
                Some(State::Working)
            ]
        );
    }

    #[test]
    fn new_sinks_pick_up_the_current_state() {
        let (mut d, _) = daemon();
        d.handle(&ev("a", "PreToolUse"), Instant::now());
        let rec = Recorder::default();
        drop(d.replace_outputs(vec![Output::all(rec.clone())], Instant::now()));
        assert_eq!(rec.take(), [Some(State::Working)]);
    }

    #[test]
    fn thinking_and_working_are_held_for_the_dwell_time() {
        let rec = Recorder::default();
        let cfg = SessionConfig {
            min_dwell: Duration::from_secs(2),
            ..Default::default()
        };
        let mut d = Daemon::new(cfg, vec![Output::all(rec.clone())]);
        let t = Instant::now();
        let ms = Duration::from_millis;
        d.handle(&ev("a", "UserPromptSubmit"), t);
        d.handle(&ev("a", "PreToolUse"), t + ms(300)); // too soon: still thinking
        d.handle(&ev("a", "PostToolUse"), t + ms(600));
        assert_eq!(rec.take(), [Some(State::Thinking)]);

        d.handle(&ev("a", "PreToolUse"), t + ms(900));
        d.tick_at(t + ms(2000), 0); // held long enough: the tick catches up
        assert_eq!(rec.take(), [Some(State::Working)]);

        // Anything else is never delayed.
        d.handle(&ev("a", "PermissionRequest"), t + ms(2100));
        d.handle(&ev("a", "Stop"), t + ms(2200));
        assert_eq!(rec.take(), [Some(State::NeedsInput), Some(State::Done)]);
    }

    #[test]
    fn quiet_hours_silence_the_outputs_also_over_midnight() {
        let (mut d, rec) = daemon();
        let t = Instant::now();
        d.set_quiet_hours(Some((22 * 60, 7 * 60)));
        d.tick_at(t, 12 * 60);
        d.handle(&ev("a", "PreToolUse"), t);
        d.tick_at(t, 22 * 60);
        assert!(d.status(t).quiet);
        d.tick_at(t, 3 * 60);
        d.tick_at(t, 7 * 60);
        assert_eq!(
            rec.take(),
            [Some(State::Working), None, Some(State::Working)]
        );

        d.set_quiet_hours(Some((9 * 60, 17 * 60)));
        d.tick_at(t, 8 * 60 + 59);
        d.tick_at(t, 9 * 60);
        d.tick_at(t, 17 * 60);
        assert_eq!(rec.take(), [None, Some(State::Working)]);
    }

    fn escalating() -> Escalation {
        Escalation {
            enabled: true,
            ..Default::default() // step 1 after 2 minutes, step 2 after 10 more
        }
    }

    #[test]
    fn a_long_wait_escalates_once_per_step_and_a_new_wait_starts_over() {
        let (mut d, rec) = daemon();
        let levels = || std::mem::take(&mut *rec.1.lock().unwrap());
        let t = Instant::now();
        let min = |m: u64| t + Duration::from_secs(m * 60);
        d.handle(&ev("a", "PermissionRequest"), t);
        for m in 1..=20 {
            d.tick_at(min(m), 0);
        }
        assert_eq!(levels(), [0u8; 0], "off by default");

        d.set_escalation(escalating());
        d.tick_at(min(20), 0);
        assert_eq!(levels(), [2], "switched on during a long wait");
        assert_eq!(d.status(min(20)).escalation, 2);

        // A second session starts waiting, then the first is answered: the
        // state never changes, but the wait that counts is the new one.
        d.handle(&ev("b", "PermissionRequest"), min(20));
        d.handle(&ev("a", "PostToolUse"), min(21));
        assert_eq!(levels(), [0]);
        d.tick_at(min(22), 0);
        d.tick_at(min(23), 0);
        d.tick_at(min(32), 0);
        assert_eq!(levels(), [1, 2]);

        d.handle(&ev("b", "PostToolUse"), min(33));
        d.handle(&ev("b", "PermissionRequest"), min(34));
        d.tick_at(min(35), 0);
        assert_eq!(
            levels(),
            [0u8; 0],
            "a new state needs no call to end the old step"
        );
        assert_eq!(
            rec.take(),
            [State::NeedsInput, State::Thinking, State::NeedsInput].map(Some)
        );
    }

    #[test]
    fn escalation_respects_pause_quiet_hours_and_preview() {
        let (mut d, rec) = daemon();
        let levels = || std::mem::take(&mut *rec.1.lock().unwrap());
        let t = Instant::now();
        let min = |m: u64| t + Duration::from_secs(m * 60);
        d.set_escalation(escalating());
        d.handle(&ev("a", "PermissionRequest"), t);

        d.set_paused(true, min(1));
        d.tick_at(min(20), 0);
        assert_eq!(levels(), [0u8; 0]);
        assert_eq!(d.status(min(20)).escalation, 0);
        d.set_paused(false, min(20)); // resumes at the step the wait has reached
        assert_eq!(levels(), [2]);

        d.set_quiet_hours(Some((22 * 60, 7 * 60)));
        d.tick_at(min(21), 23 * 60);
        d.tick_at(min(22), 23 * 60);
        assert_eq!(levels(), [0u8; 0]);

        d.set_quiet_hours(None);
        d.tick_at(min(23), 0);
        assert_eq!(levels(), [2]);
        d.preview(State::NeedsInput, min(24), min(23));
        assert_eq!(levels(), [0], "a preview shows the plain look");
        rec.take();
    }

    #[test]
    fn each_output_escalates_on_its_own_scope() {
        let (shop, all) = (Recorder::default(), Recorder::default());
        let mut d = Daemon::new(
            SessionConfig::default(),
            vec![
                Output::scoped(Some("C:/dev/shop".into()), shop.clone()),
                Output::all(all.clone()),
            ],
        );
        d.set_escalation(escalating());
        let t = Instant::now();
        let min = |m: u64| t + Duration::from_secs(m * 60);
        d.handle(&ev("other", "PermissionRequest"), t);
        let mut e = ev("shop", "PermissionRequest");
        e.cwd = Some(r"C:\dev\shop".into());
        d.handle(&e, min(11));
        d.tick_at(min(13), 0);
        assert_eq!(*shop.1.lock().unwrap(), [1]);
        assert_eq!(*all.1.lock().unwrap(), [1, 2]);
    }

    #[test]
    fn done_kept_until_seen_goes_when_the_window_is_looked_at() {
        let rec = Recorder::default();
        let cfg = SessionConfig {
            done_until_seen: true,
            ..Default::default()
        };
        let mut d = Daemon::new(cfg, vec![Output::all(rec.clone())]);
        let t = Instant::now();
        let s = Duration::from_secs;
        d.set_user_idle(s(300), t);
        d.handle(&ev("a", "Stop"), t);
        d.tick_at(t + s(600), 0);
        assert_eq!(rec.take(), [Some(State::Done)]);
        d.seen(t + s(601));
        assert_eq!(rec.take(), [None]);

        // In quiet hours nobody sees it: it fades after its hold time.
        d.set_quiet_hours(Some((22 * 60, 7 * 60)));
        d.handle(&ev("a", "Stop"), t + s(700));
        d.tick_at(t + s(731), 23 * 60);
        d.set_quiet_hours(None);
        d.tick_at(t + s(732), 0);
        assert_eq!(rec.take(), [Some(State::Done), None]);
    }

    #[test]
    fn scoped_outputs_follow_their_own_folder() {
        let (shop, docs, all) = (
            Recorder::default(),
            Recorder::default(),
            Recorder::default(),
        );
        let mut d = Daemon::new(
            SessionConfig::default(),
            vec![
                Output::scoped(Some("C:/dev/shop".into()), shop.clone()),
                Output::scoped(Some("C:/dev/docs".into()), docs.clone()),
                Output::all(all.clone()),
            ],
        );
        let t = Instant::now();
        let mut e = ev("a", "PreToolUse");
        e.cwd = Some(r"C:\dev\shop".into());
        d.handle(&e, t);
        let mut e = ev("b", "PermissionRequest");
        e.cwd = Some(r"C:\dev\docs\guide".into());
        d.handle(&e, t);
        assert_eq!(shop.take(), [Some(State::Working)]);
        assert_eq!(docs.take(), [Some(State::NeedsInput)]);
        assert_eq!(all.take(), [Some(State::Working), Some(State::NeedsInput)]);
        assert_eq!(d.shown(), State::NeedsInput);
    }

    #[test]
    fn status_lists_project_state_and_age_only() {
        let mut d = Daemon::new(SessionConfig::default(), vec![]);
        let mut e = ev("a", "PermissionRequest");
        e.cwd = Some("C:\\Development\\shop".into());
        let t = Instant::now();
        d.handle(&e, t);
        let group = d.registry.get("a").unwrap().group("a");
        assert_eq!(
            serde_json::to_value(d.status(t + Duration::from_secs(12))).unwrap(),
            serde_json::json!({
                "state": "needs_input",
                "paused": false,
                "quiet": false,
                "sessions": [{
                    "project": "shop", "group": group, "state": "needs_input", "seconds": 12,
                    "history": [
                        { "state": "idle", "seconds_ago": 12 },
                        { "state": "needs_input", "seconds_ago": 12 }
                    ],
                    "subagents": []
                }],
                "last_event_seconds": 12,
                "waiting_seconds": 12,
                "escalation": 0
            })
        );
    }

    #[test]
    fn limits_outlive_a_restart_until_switched_off() {
        let dir = std::env::temp_dir().join(format!("sessionglow-usage-{}", std::process::id()));
        let file = dir.join("usage.json");
        let start = || {
            let mut d = Daemon::new(SessionConfig::default(), vec![]);
            d.remember_usage(file.clone());
            d
        };
        let percent = |d: &Daemon| {
            let usage = d.status(Instant::now()).usage;
            usage.and_then(|u| u.five_hour).map(|g| g.percent)
        };
        let mut d = start();
        assert_eq!(percent(&d), None);
        let report = r#"{ "session_id": "secret-id", "rate_limits":
            { "five_hour": { "used_percentage": 12, "resets_at": 99999999999 } } }"#;
        d.report(&serde_json::from_str(report).unwrap());
        assert!(!std::fs::read_to_string(&file).unwrap().contains("secret"));

        let mut d = start();
        assert_eq!(percent(&d), Some(12));
        d.forget_usage();
        assert_eq!((percent(&d), percent(&start())), (None, None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lamps_glow_on_news_of_the_sessions_they_follow() {
        let (all, mine) = (Recorder::default(), Recorder::default());
        let outputs = vec![
            Output::all(all.clone()),
            Output::scoped(Some("/a".into()), mine.clone()),
        ];
        let mut d = Daemon::new(SessionConfig::default(), outputs);
        let now = Instant::now();
        let mut send = |session: &str, name: &str| {
            let cwd = Some(format!("/{session}"));
            d.handle(
                &HookEvent {
                    cwd,
                    ..ev(session, name)
                },
                now,
            );
        };
        let glows = |r: &Recorder| std::mem::take(&mut *r.2.lock().unwrap());

        send("a", "SessionStart");
        send("a", "UserPromptSubmit");
        send("a", "PreToolUse");
        send("a", "PostToolUse");
        send("b", "UserPromptSubmit");
        send("b", "Stop");
        let tool = [State::Thinking, State::Working, State::Thinking];
        assert_eq!(
            glows(&all),
            [&tool[..], &[State::Thinking, State::Done]].concat()
        );
        assert_eq!(glows(&mine), tool);

        // While one session waits for the user, only another that waits may glow.
        send("a", "PermissionRequest");
        send("b", "UserPromptSubmit");
        assert_eq!(glows(&all), [State::NeedsInput]);
        assert_eq!(glows(&mine), [State::NeedsInput]);
    }
}

//! Install and uninstall the Claude Code hooks in `settings.json` (SPEC section 5).
//!
//! The file belongs to the user: entries are merged in, never overwritten, and
//! uninstall removes exactly the entries that carry our marker.

use std::path::{Path, PathBuf};
use std::{fs, io, io::Write};

use serde_json::{Map, Value, json};

use crate::Agent;

/// The Claude Code events we listen to. The first twelve carry the states, see
/// `is_installed`.
const CLAUDE_EVENTS: [&str; 17] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "Notification",
    "Elicitation",
    "ElicitationResult",
    "Stop",
    "StopFailure",
    "Interrupt",
    "SessionEnd",
    "SubagentStart",
    "SubagentStop",
    "PreCompact",
    "PostCompact",
    "SessionStart",
];

/// Codex (OpenAI) runs command hooks only. Its payloads carry the same
/// `session_id`, `cwd` and `hook_event_name` fields and the same event names
/// as Claude Code's, so the daemon needs no separate mapping for it.
// shortcut: no error state for Codex; its only failure event (PostModelRequest
// with status failed) also fires for attempts that are retried.
const CODEX_EVENTS: [&str; 8] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
    "Interrupt",
    "SessionEnd",
];

/// Gemini CLI: command hooks only, in the same outer shape as Claude Code's,
/// with `session_id`, `cwd` and `hook_event_name` in the payload.
// shortcut: no error state for Gemini CLI, it has no failed-turn event.
const GEMINI_EVENTS: [&str; 7] = [
    "SessionStart",
    "BeforeAgent",
    "BeforeTool",
    "AfterTool",
    "Notification",
    "AfterAgent",
    "SessionEnd",
];

/// Droid (Factory): command hooks only, Claude Code's file shape, payload
/// and event names. Needs input comes from `Notification`; there is no
/// `PermissionRequest`.
// shortcut: no error state for Droid, it has no failed-turn event.
const DROID_EVENTS: [&str; 8] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Notification",
    "Stop",
    "SubagentStop",
    "SessionEnd",
];

/// Qwen Code: Claude Code's file shape, payload and event names.
const QWEN_EVENTS: [&str; 12] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "Notification",
    "Stop",
    "StopFailure",
    "SubagentStart",
    "SubagentStop",
    "SessionEnd",
];

/// Cursor desktop: only events whose hooks cannot block. Its permission
/// hooks (`preToolUse`, `beforeShellExecution`, `beforeMCPExecution`,
/// `beforeReadFile`, `subagentStart`) block the action when the output is
/// not valid JSON, and `beforeSubmitPrompt` can refuse the prompt: none of
/// them is ever registered.
// shortcut: no working, needs-input or error state for Cursor; those need
// the hooks above, or the `status` field of `stop`, which we do not read.
const CURSOR_EVENTS: [&str; 5] = [
    "sessionStart",
    "postToolUse",
    "afterAgentThought",
    "stop",
    "sessionEnd",
];

/// The name of our hook set in Antigravity's `hooks.json`.
const HOOK_SET: &str = "sessionglow";
const WRONG_SHAPE: &str = "the hooks file has an unexpected shape; not changing it";

fn is_our_set(set: &Value) -> bool {
    set.to_string().contains(CLI_STEM)
}

/// Marks an HTTP hook as ours. Older versions installed those; they are still
/// recognised, to be replaced or removed.
const MARKER_HEADER: &str = "X-Sessionglow";
const CLI_STEM: &str = "sessionglow-cli";

/// `~/.claude/settings.json`, or under `CLAUDE_CONFIG_DIR` when that is set.
pub fn settings_path() -> Option<PathBuf> {
    Some(agent_dir("CLAUDE_CONFIG_DIR", ".claude")?.join("settings.json"))
}

/// `~/.codex/hooks.json`, or under `CODEX_HOME` when that is set.
pub fn codex_path() -> Option<PathBuf> {
    Some(agent_dir("CODEX_HOME", ".codex")?.join("hooks.json"))
}

/// `~/.gemini/settings.json`.
pub fn gemini_path() -> Option<PathBuf> {
    // The variable is ours, for trying it out in a scratch folder.
    Some(agent_dir("SESSIONGLOW_GEMINI_DIR", ".gemini")?.join("settings.json"))
}

pub(crate) fn agent_dir(override_var: &str, folder: &str) -> Option<PathBuf> {
    std::env::var_os(override_var)
        .map(PathBuf::from)
        .or_else(|| {
            let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            std::env::var_os(home).map(|h| PathBuf::from(h).join(folder))
        })
}

fn is_ours(handler: &Value) -> bool {
    match handler["type"].as_str() {
        Some("http") => handler["headers"].get(MARKER_HEADER).is_some(),
        Some("command") => {
            let command = handler["command"].as_str().unwrap_or_default();
            let stem = Path::new(command).file_stem().and_then(|s| s.to_str());
            // Claude Code: exec form with `args`. Codex: one command line.
            (stem == Some(CLI_STEM) && handler["args"][0] == "hook")
                || (command.contains(CLI_STEM) && command.contains(" hook --port "))
        }
        _ => false,
    }
}

/// Our handlers in the settings, as (event, handler) pairs.
fn ours(settings: &Value) -> impl Iterator<Item = (&str, &Value)> {
    settings["hooks"]
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(event, groups)| {
            groups
                .as_array()
                .into_iter()
                .flatten()
                // Claude Code's shape: groups of handlers. Cursor's: the
                // entry is the handler itself.
                .flat_map(|group| {
                    let handlers = group["hooks"].as_array().into_iter().flatten();
                    handlers.chain(std::iter::once(group))
                })
                .filter(|h| is_ours(h))
                .map(move |h| (event.as_str(), h))
        })
}

/// True when every event the states need has one of our handlers. The events
/// after the first twelve were added later, so an older install without them
/// still counts as connected, and as `is_outdated`.
pub fn is_installed(settings: &Value) -> bool {
    has_all(settings, &CLAUDE_EVENTS[..12])
}

/// Connected by an older version: some events are not reported yet, or they go
/// over HTTP hooks, which fail visibly while the app is closed.
pub fn is_outdated(settings: &Value) -> bool {
    is_installed(settings)
        && (!has_all(settings, &CLAUDE_EVENTS) || ours(settings).any(|(_, h)| h["type"] == "http"))
}

/// The events an agent with command hooks in Claude Code's file shape gets.
fn command_events(agent: Agent) -> &'static [&'static str] {
    match agent {
        Agent::Codex => &CODEX_EVENTS,
        Agent::Gemini => &GEMINI_EVENTS,
        Agent::Cursor => &CURSOR_EVENTS,
        Agent::Droid => &DROID_EVENTS,
        Agent::Qwen => &QWEN_EVENTS,
        _ => &[],
    }
}

pub fn commands_installed(settings: &Value, agent: Agent) -> bool {
    if agent == Agent::Antigravity {
        return settings.get(HOOK_SET).is_some_and(is_our_set);
    }
    has_all(settings, command_events(agent))
}

fn has_all(settings: &Value, wanted: &[&str]) -> bool {
    let events: Vec<_> = ours(settings).map(|(event, _)| event).collect();
    !wanted.is_empty() && wanted.iter().all(|e| events.contains(e))
}

/// Add our command hook to an agent's hooks file for a daemon on `port`:
/// one handler per event, running `sessionglow-cli hook --agent <name>`.
/// Safe to repeat. The CLI's `hook` never waits long and always exits 0.
pub fn install_commands(
    settings: &mut Value,
    agent: Agent,
    port: u16,
    cli: &Path,
) -> Result<(), String> {
    if settings.get(HOOK_SET).is_some_and(|set| !is_our_set(set)) {
        return Err(format!(
            "a hook set named {HOOK_SET} exists and is not ours; not changing it"
        ));
    }
    uninstall(settings);
    let line = format!(
        "{} hook --port {port} --agent {}",
        command_path(cli),
        agent.name()
    );
    if agent == Agent::Antigravity {
        // Antigravity: a map of named hook sets. Tool events take matcher
        // groups, the others a plain list of handlers. Timeout in seconds.
        // It runs the command through cmd.exe on Windows, and failures of a
        // hook are logged and ignored.
        let handler = json!({ "type": "command", "command": line, "timeout": 5 });
        let group = json!([{ "matcher": "", "hooks": [handler] }]);
        let set = json!({
            "SessionStart": [handler],
            "PreInvocation": [handler],
            "PreToolUse": group,
            "PostToolUse": group,
            "Stop": [handler],
        });
        let file = settings.as_object_mut().ok_or(WRONG_SHAPE)?;
        file.insert(HOOK_SET.to_owned(), set);
        return Ok(());
    }
    for &event in command_events(agent) {
        let mut handler = json!({ "type": "command", "command": line });
        match agent {
            // Codex runs new hooks only after the user has trusted them with
            // `/hooks`, and always runs SessionEnd synchronously.
            Agent::Codex => {
                handler["timeout"] = json!(2);
                if event != "SessionEnd" {
                    handler["async"] = json!(true);
                }
            }
            // Gemini waits for its hooks; its timeout is in milliseconds.
            Agent::Gemini => {
                handler["name"] = json!("sessionglow");
                handler["timeout"] = json!(3000);
            }
            // Droid: timeout in seconds (its default is 60).
            Agent::Droid => handler["timeout"] = json!(5),
            // Qwen Code: exec form, so no shell and no quoting; timeout in
            // seconds. `async` hooks run in the background and cannot
            // return a decision. Command hooks rather than its HTTP hooks:
            // those cannot be async, wait up to their timeout, and three
            // refused connections mute a hook for the rest of the session.
            Agent::Qwen => {
                handler["command"] = json!(cli.to_string_lossy());
                handler["args"] = json!(["hook", "--port", port.to_string(), "--agent", "qwen"]);
                handler["name"] = json!("sessionglow");
                handler["timeout"] = json!(5);
                if event != "SessionEnd" {
                    handler["async"] = json!(true);
                }
            }
            // Cursor: flat entries, timeout in seconds, and a file version.
            Agent::Cursor => {
                handler["command"] = json!(format!(
                    "{} hook --port {port} --agent cursor",
                    powershell_path(cli)
                ));
                handler["timeout"] = json!(5);
                push(settings, event, handler)?;
                continue;
            }
            _ => {}
        }
        add(settings, event, handler)?;
    }
    if agent == Agent::Cursor && settings.get("version").is_none() {
        settings["version"] = json!(1);
    }
    Ok(())
}

// shortcut: quoting a path with spaces is right for cmd and sh but not for
// PowerShell; revisit once it is known which shell Codex and Gemini CLI use
// on Windows.
pub(crate) fn command_path(cli: &Path) -> String {
    let cli = cli.to_string_lossy();
    if cli.contains(' ') {
        format!("\"{cli}\"")
    } else {
        cli.into_owned()
    }
}

/// Cursor runs hook commands through PowerShell on Windows, where a quoted
/// path only runs behind the call operator.
fn powershell_path(cli: &Path) -> String {
    let quoted = command_path(cli);
    if cfg!(windows) && quoted.starts_with('"') {
        format!("& {quoted}")
    } else {
        quoted
    }
}

fn add(settings: &mut Value, event: &str, handler: Value) -> Result<(), String> {
    push(settings, event, json!({ "hooks": [handler] }))
}

fn push(settings: &mut Value, event: &str, entry: Value) -> Result<(), String> {
    settings
        .as_object_mut()
        .ok_or(WRONG_SHAPE)?
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(WRONG_SHAPE)?
        .entry(event)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or(WRONG_SHAPE)?
        .push(entry);
    Ok(())
}

/// Remove our handlers, then every group, event and `hooks` object that this
/// leaves empty.
pub fn uninstall(settings: &mut Value) {
    // Antigravity's file: our named hook set, nothing else.
    if settings.get(HOOK_SET).is_some_and(is_our_set) {
        settings.as_object_mut().unwrap().shift_remove(HOOK_SET);
    }
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    if hooks.is_empty() {
        return; // the user's own, we never leave one behind
    }
    hooks.retain(|_, groups| {
        let Some(groups) = groups.as_array_mut() else {
            return true; // not a shape we wrote: leave it alone
        };
        let mut touched = false;
        groups.retain_mut(|group| {
            let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                // Cursor's shape: the entry is the handler itself.
                let ours = is_ours(group);
                touched |= ours;
                return !ours;
            };
            let before = handlers.len();
            handlers.retain(|h| !is_ours(h));
            touched |= handlers.len() != before;
            handlers.len() == before || !handlers.is_empty()
        });
        !(touched && groups.is_empty())
    });
    if hooks.is_empty() {
        settings.as_object_mut().unwrap().remove("hooks");
    }
}

/// Add our hooks for a daemon on `port`: one command hook per event, running
/// `cli`, the `sessionglow-cli` executable.
/// Safe to repeat: earlier entries of ours are replaced.
// Not HTTP hooks: with the app closed, Claude Code reports each refused
// connection as a failed hook, on every action.
pub fn install(settings: &mut Value, port: u16, cli: &Path) -> Result<(), String> {
    uninstall(settings);
    for event in CLAUDE_EVENTS {
        // Exec form (`args`): no shell involved, so it behaves the same under
        // Git Bash and PowerShell.
        let mut handler = json!({
            "type": "command",
            "command": cli.to_string_lossy(),
            "args": ["hook", "--port", port.to_string()],
            "timeout": 2,
        });
        // In the background, so Claude Code never waits for us. Not at the
        // session's end: nothing promises that a background hook still runs.
        if event != "SessionEnd" {
            handler["async"] = json!(true);
        }
        add(settings, event, handler)?;
    }
    Ok(())
}

/// Read `settings.json`; a missing file is an empty object. A file that is not
/// valid JSON is an error, so it is never overwritten.
pub fn read(path: &Path) -> Result<Value, String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(json!({})),
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            format!(
                "{} is not valid JSON ({e}); not changing it",
                path.display()
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Write `settings.json` through a temporary file, so a crash cannot leave a
/// half-written file behind.
pub fn write(path: &Path, settings: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())? + "\n";
    let temp = path.with_extension("json.sessionglow-tmp");
    let io = |e: io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    let mut file = fs::File::create(&temp).map_err(io)?;
    // The new file takes the old one's place, and must stay as private as that was.
    #[cfg(unix)]
    if let Ok(old) = fs::metadata(path) {
        file.set_permissions(old.permissions()).map_err(io)?;
    }
    file.write_all(text.as_bytes()).map_err(io)?;
    drop(file);
    fs::rename(&temp, path).map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXISTING: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/settings_existing.json"
    ));

    fn cli() -> &'static Path {
        Path::new(r"C:\Tools\sessionglow-cli.exe")
    }

    #[test]
    fn install_into_empty_settings_and_uninstall_leaves_nothing() {
        let mut settings = json!({});
        assert!(!is_installed(&settings));
        install(&mut settings, 17360, cli()).unwrap();
        assert!(is_installed(&settings));
        let mut handler = json!({
            "type": "command",
            "command": r"C:\Tools\sessionglow-cli.exe",
            "args": ["hook", "--port", "17360"],
            "timeout": 2,
            "async": true,
        });
        for event in ["SessionStart", "PreToolUse", "Stop"] {
            assert_eq!(settings["hooks"][event], json!([{ "hooks": [handler] }]));
        }
        // The session is closing: a background process might not get to run.
        handler.as_object_mut().unwrap().remove("async");
        assert_eq!(
            settings["hooks"]["SessionEnd"],
            json!([{ "hooks": [handler] }])
        );
        uninstall(&mut settings);
        assert_eq!(settings, json!({}));
    }

    #[test]
    fn existing_settings_survive_a_round_trip_byte_for_byte() {
        let original: Value = serde_json::from_str(EXISTING).unwrap();
        let mut settings = original.clone();
        install(&mut settings, 17360, cli()).unwrap();
        assert!(is_installed(&settings));
        // The user's own hooks are still there, ahead of ours.
        assert_eq!(settings["hooks"]["Stop"][0], original["hooks"]["Stop"][0]);
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(settings["permissions"], original["permissions"]);

        uninstall(&mut settings);
        // Same content and same key order as before.
        assert_eq!(
            serde_json::to_string_pretty(&settings).unwrap(),
            serde_json::to_string_pretty(&original).unwrap()
        );
    }

    #[test]
    fn installing_twice_or_with_a_new_port_does_not_duplicate() {
        let mut settings: Value = serde_json::from_str(EXISTING).unwrap();
        install(&mut settings, 17360, cli()).unwrap();
        install(&mut settings, 18000, cli()).unwrap();
        let ports: Vec<_> = ours(&settings)
            .filter(|(event, _)| *event == "Stop")
            .map(|(_, h)| h["args"][2].as_str().unwrap())
            .collect();
        assert_eq!(ports, ["18000"]);
        assert_eq!(ours(&settings).count(), CLAUDE_EVENTS.len());
    }

    /// Up to 0.1 the events went over HTTP hooks, which Claude Code reports
    /// as failed on every action while the app is closed.
    #[test]
    fn http_hooks_of_an_older_version_are_outdated_and_replaced() {
        let original: Value = serde_json::from_str(EXISTING).unwrap();
        let mut settings = original.clone();
        for event in CLAUDE_EVENTS {
            let handler = json!({
                "type": "http",
                "url": "http://127.0.0.1:17360/hook",
                "timeout": 2,
                "headers": { "X-Sessionglow": "1" },
            });
            add(&mut settings, event, handler).unwrap();
        }
        let mut removed = settings.clone();
        assert!(is_installed(&settings) && is_outdated(&settings));

        install(&mut settings, 17360, cli()).unwrap();
        assert!(is_installed(&settings) && !is_outdated(&settings));
        assert!(ours(&settings).all(|(_, h)| h["type"] == "command"));

        uninstall(&mut removed);
        assert_eq!(removed, original);
    }

    #[test]
    fn codex_hooks_install_next_to_others_and_uninstall_cleanly() {
        let theirs = json!({ "hooks": { "Stop": [ { "hooks": [
            { "type": "command", "command": "notify-send done" }
        ] } ] } });
        let mut settings = theirs.clone();
        let cli = Path::new(r"C:\tools\sessionglow-cli.exe");
        install_commands(&mut settings, Agent::Codex, 17360, cli).unwrap();
        install_commands(&mut settings, Agent::Codex, 17360, cli).unwrap();
        assert!(commands_installed(&settings, Agent::Codex));
        assert!(!is_installed(&settings));
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 2);
        let start = &settings["hooks"]["SessionStart"][0]["hooks"][0];
        assert_eq!(
            start["command"],
            r"C:\tools\sessionglow-cli.exe hook --port 17360 --agent codex"
        );
        assert_eq!(start["async"], true);
        assert!(
            settings["hooks"]["SessionEnd"][0]["hooks"][0]
                .get("async")
                .is_none()
        );

        // Gemini CLI: same file shape, its own events.
        let mut gemini = theirs.clone();
        install_commands(&mut gemini, Agent::Gemini, 17360, cli).unwrap();
        assert!(commands_installed(&gemini, Agent::Gemini));
        assert_eq!(
            gemini["hooks"]["BeforeTool"][0]["hooks"][0]["command"],
            r"C:\tools\sessionglow-cli.exe hook --port 17360 --agent gemini"
        );
        uninstall(&mut gemini);
        assert_eq!(gemini, theirs);

        uninstall(&mut settings);
        assert_eq!(settings, theirs);
    }

    #[test]
    fn partial_install_is_not_installed() {
        let mut settings = json!({});
        install(&mut settings, 17360, cli()).unwrap();
        assert!(!is_outdated(&settings));
        let hooks = settings["hooks"].as_object_mut().unwrap();
        hooks.remove("PreCompact");
        assert!(is_outdated(&settings) && is_installed(&settings));
        settings["hooks"].as_object_mut().unwrap().remove("Stop");
        assert!(!is_installed(&settings));
    }

    #[test]
    fn unexpected_shapes_are_refused_not_overwritten() {
        for odd in [
            json!([]),
            json!({ "hooks": [] }),
            json!({ "hooks": { "Stop": {} } }),
        ] {
            let mut settings = odd.clone();
            assert!(install(&mut settings, 17360, cli()).is_err(), "{odd}");
        }
    }

    /// Claude Code's settings may hold keys (`env`): private stays private.
    #[cfg(unix)]
    #[test]
    fn writing_keeps_the_files_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sessionglow-mode-{}", std::process::id()));
        let path = dir.join("settings.json");
        write(&path, &json!({})).unwrap();
        for mode in [0o600, 0o640] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            write(&path, &json!({ "model": "opus" })).unwrap();
            let now = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(now & 0o777, mode);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_round_trip_and_invalid_json_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("sessionglow-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        assert_eq!(read(&path).unwrap(), json!({}));
        write(&path, &json!({ "model": "opus" })).unwrap();
        assert_eq!(read(&path).unwrap(), json!({ "model": "opus" }));

        fs::write(&path, "{ not json").unwrap();
        assert!(read(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
        fs::remove_dir_all(&dir).unwrap();
    }
}

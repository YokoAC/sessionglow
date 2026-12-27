//! One door for connecting a coding agent to sessionglow: Claude Code and
//! Codex through hooks in their settings (`hooks`), OpenCode through a plugin
//! file, Pi through an extension file, GitHub Copilot CLI, Kiro CLI and Grok
//! Build CLI through a hooks file of our own.
//! Cursor and Antigravity through hooks merged into their `hooks.json`, Droid
//! and Qwen Code through hooks in their `settings.json`.
//! Every file touched belongs to the user: merge, never overwrite.

use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::hooks;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
    Opencode,
    Copilot,
    Gemini,
    Kiro,
    Pi,
    Grok,
    Cursor,
    Antigravity,
    Droid,
    Qwen,
}

impl Agent {
    pub const ALL: [Agent; 12] = [
        Agent::Claude,
        Agent::Codex,
        Agent::Opencode,
        Agent::Copilot,
        Agent::Gemini,
        Agent::Kiro,
        Agent::Pi,
        Agent::Grok,
        Agent::Cursor,
        Agent::Antigravity,
        Agent::Droid,
        Agent::Qwen,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Opencode => "opencode",
            Agent::Copilot => "copilot",
            Agent::Gemini => "gemini",
            Agent::Kiro => "kiro",
            Agent::Pi => "pi",
            Agent::Grok => "grok",
            Agent::Cursor => "cursor",
            Agent::Antigravity => "antigravity",
            Agent::Droid => "droid",
            Agent::Qwen => "qwen",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }

    /// The file `install` changes: the agent's hook settings or our plugin.
    pub fn path(self) -> Option<PathBuf> {
        match self {
            Agent::Claude => hooks::settings_path(),
            Agent::Codex => hooks::codex_path(),
            Agent::Gemini => hooks::gemini_path(),
            Agent::Droid => hooks::agent_dir("SESSIONGLOW_FACTORY_DIR", ".factory")
                .map(|dir| dir.join("settings.json")),
            Agent::Qwen => hooks::agent_dir("SESSIONGLOW_QWEN_DIR", ".qwen")
                .map(|dir| dir.join("settings.json")),
            // Antigravity keeps its hooks under Gemini's folder.
            Agent::Antigravity => hooks::agent_dir("SESSIONGLOW_GEMINI_DIR", ".gemini")
                .map(|dir| dir.join("config").join("hooks.json")),
            Agent::Cursor => hooks::agent_dir("SESSIONGLOW_CURSOR_DIR", ".cursor")
                .map(|dir| dir.join("hooks.json")),
            Agent::Opencode => home().map(|h| h.join(".config/opencode/plugins/sessionglow.js")),
            // Copilot CLI reads every *.json in its hooks folder: we own one file.
            Agent::Copilot => hooks::agent_dir("COPILOT_HOME", ".copilot")
                .map(|dir| dir.join("hooks").join("sessionglow.json")),
            // Grok Build CLI reads every *.json in its personal hooks folder.
            Agent::Grok => hooks::agent_dir("GROK_HOME", ".grok")
                .map(|dir| dir.join("hooks").join("sessionglow.json")),
            // Pi loads every *.ts in its global extensions folder.
            Agent::Pi => hooks::agent_dir("SESSIONGLOW_PI_DIR", ".pi/agent")
                .map(|dir| dir.join("extensions").join("sessionglow.ts")),
            // Kiro CLI loads every *.json in its global hooks folder as well.
            Agent::Kiro => hooks::agent_dir("SESSIONGLOW_KIRO_DIR", ".kiro")
                .map(|dir| dir.join("hooks").join("sessionglow.json")),
        }
    }

    /// For the agents that get a file of our own: the text that marks it as
    /// ours. `None` for the agents whose settings file we merge into.
    fn marker(self) -> Option<&'static str> {
        match self {
            Agent::Opencode => Some(PLUGIN_MARKER),
            Agent::Pi => Some(PI_MARKER),
            Agent::Copilot | Agent::Kiro | Agent::Grok => Some("sessionglow-cli"),
            _ => None,
        }
    }

    fn is_our_file(self, path: &Path) -> bool {
        self.marker()
            .is_some_and(|m| fs::read_to_string(path).is_ok_and(|text| text.contains(m)))
    }

    pub fn installed(self) -> bool {
        self.path().is_some_and(|path| self.installed_at(&path))
    }

    /// Connected, but by a version that set up the hooks differently.
    pub fn outdated(self) -> bool {
        self == Agent::Claude
            && self
                .path()
                .is_some_and(|path| hooks::read(&path).is_ok_and(|s| hooks::is_outdated(&s)))
    }

    fn installed_at(self, path: &Path) -> bool {
        match self {
            Agent::Claude => hooks::read(path).is_ok_and(|s| hooks::is_installed(&s)),
            _ if self.marker().is_some() => self.is_our_file(path),
            _ => hooks::read(path).is_ok_and(|s| hooks::commands_installed(&s, self)),
        }
    }

    /// Connect the agent to a daemon on `port`. `cli` is the `sessionglow-cli`
    /// executable: every agent but OpenCode and Pi runs it. Returns the file that was written.
    pub fn install(self, port: u16, cli: Option<&Path>) -> Result<PathBuf, String> {
        let path = self.path().ok_or("cannot find the home directory")?;
        self.install_at(&path, port, cli)?;
        Ok(path)
    }

    fn install_at(self, path: &Path, port: u16, cli: Option<&Path>) -> Result<(), String> {
        let need_cli = || cli.ok_or("sessionglow-cli was not found next to the app");
        if self.marker().is_some() {
            let text = match self {
                Agent::Opencode => opencode_plugin(port),
                Agent::Pi => pi_extension(port),
                Agent::Copilot => copilot_hooks(port, need_cli()?),
                Agent::Grok => grok_hooks(port, need_cli()?),
                _ => kiro_hooks(port, need_cli()?),
            };
            if path.exists() && !self.is_our_file(path) {
                return Err(format!(
                    "{} exists and is not ours; not changing it",
                    path.display()
                ));
            }
            let io = |e: io::Error| format!("{}: {e}", path.display());
            fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(io)?;
            return fs::write(path, text).map_err(io);
        }
        let mut settings = hooks::read(path)?;
        match self {
            Agent::Claude => hooks::install(&mut settings, port, need_cli()?)?,
            _ => hooks::install_commands(&mut settings, self, port, need_cli()?)?,
        }
        hooks::write(path, &settings)
    }

    pub fn uninstall(self) -> Result<PathBuf, String> {
        let path = self.path().ok_or("cannot find the home directory")?;
        self.uninstall_at(&path)?;
        Ok(path)
    }

    /// Removes our file, or our entries from the user's file. A file at our
    /// path that is not ours is left as it is.
    fn uninstall_at(self, path: &Path) -> Result<(), String> {
        if self.marker().is_some() {
            if self.is_our_file(path) {
                fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        } else if path.exists() {
            let settings = hooks::read(path)?;
            let mut without = settings.clone();
            hooks::uninstall(&mut without);
            // A file without anything of ours keeps even its layout.
            if without != settings {
                hooks::write(path, &without)?;
            }
        }
        if self == Agent::Claude {
            remove_mod(&mod_dir(path))?;
        }
        Ok(())
    }

    /// Before the program itself is removed. One agent's unreadable file does
    /// not keep the others connected; the error names every one that failed.
    pub fn uninstall_all() -> Result<(), String> {
        let failed: Vec<_> = Self::ALL
            .into_iter()
            .filter_map(|agent| agent.uninstall().err())
            .collect();
        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join("\n"))
        }
    }
}

const MOD_MARKER: &str = "// sessionglow mod for Claude Code";

/// Claude Code loads every plugin folder in `skills` beside its settings, in
/// the terminal and in the desktop app.
fn mod_dir(settings: &Path) -> PathBuf {
    settings.with_file_name("skills").join("sessionglow")
}

fn is_our_mod(dir: &Path) -> bool {
    fs::read_to_string(dir.join("hooks/register.js")).is_ok_and(|text| text.contains(MOD_MARKER))
}

fn write_mod(dir: &Path, port: u16) -> Result<(), String> {
    if dir.exists() && !is_our_mod(dir) {
        return Err(format!(
            "{} exists and is not ours; not changing it",
            dir.display()
        ));
    }
    let manifest = serde_json::json!({
        "name": "sessionglow",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Passes plan limits and context fill to the sessionglow app on this computer",
    });
    let code = include_str!("claude-mod.js").replace("__PORT__", &port.to_string());
    // The code first: it carries the marker that makes the folder ours.
    for (file, text) in [
        ("hooks/register.js", code),
        (
            "hooks/hooks.json",
            r#"{ "modules": ["./register.js"] }"#.into(),
        ),
        (".claude-plugin/plugin.json", manifest.to_string()),
    ] {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap_or(dir))
            .and_then(|()| fs::write(&path, text))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Removes the whole folder, with the type files Claude Code puts into it.
fn remove_mod(dir: &Path) -> Result<(), String> {
    if !is_our_mod(dir) {
        return Ok(());
    }
    fs::remove_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Is the usage gauge on: is our mod in Claude Code's folder?
pub fn usage_on() -> bool {
    hooks::settings_path().is_some_and(|path| is_our_mod(&mod_dir(&path)))
}

/// Switch the usage gauge on (with the daemon's port) or off.
pub fn set_usage(port: Option<u16>) -> Result<(), String> {
    let dir = mod_dir(&hooks::settings_path().ok_or("cannot find the home directory")?);
    match port {
        Some(port) => write_mod(&dir, port),
        None => remove_mod(&dir),
    }
}

fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from)
}

const PLUGIN_MARKER: &str = "// sessionglow plugin for OpenCode";

fn opencode_plugin(port: u16) -> String {
    include_str!("opencode.js").replace("__PORT__", &port.to_string())
}

const PI_MARKER: &str = "// sessionglow extension for Pi";

/// Our extension for Pi. Plain JavaScript in a `.ts` file: Pi loads it
/// through jiti, uncompiled.
fn pi_extension(port: u16) -> String {
    include_str!("pi.ts").replace("__PORT__", &port.to_string())
}

/// Copilot CLI's event names (camelCase). Its payload carries no event name,
/// so each hook passes its own with `--event`.
const COPILOT_EVENTS: [&str; 12] = [
    "sessionStart",
    "userPromptSubmitted",
    "preToolUse",
    "postToolUse",
    "postToolUseFailure",
    "permissionRequest",
    "notification",
    "agentStop",
    "errorOccurred",
    "subagentStart",
    "subagentStop",
    "sessionEnd",
];

/// Our hooks file for Copilot CLI. `exec` runs the CLI without a shell, so
/// the path needs no quoting. The CLI prints nothing and always exits 0,
/// which Copilot reads as "no decision".
fn copilot_hooks(port: u16, cli: &Path) -> String {
    let hooks: serde_json::Map<String, serde_json::Value> = COPILOT_EVENTS
        .iter()
        .map(|event| {
            let hook = serde_json::json!({
                "type": "command",
                "exec": cli,
                "args": ["hook", "--port", port.to_string(), "--agent", "copilot", "--event", event],
                "timeoutSec": 5,
            });
            ((*event).to_owned(), serde_json::json!([hook]))
        })
        .collect();
    let file = serde_json::json!({ "version": 1, "hooks": hooks });
    serde_json::to_string_pretty(&file).expect("plain JSON") + "\n"
}

/// Kiro CLI's triggers. Its payload has Claude Code's `hook_event_name`,
/// `session_id` and `cwd`. `PermissionRequest` needs Kiro CLI 3.4.
// shortcut: no error state for Kiro CLI, it has no failed-turn trigger.
const KIRO_EVENTS: [&str; 8] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
    "SubagentStop",
    "SessionEnd",
];

/// Our hooks file for Kiro CLI (`version: "v1"`). Kiro adds a hook's stdout
/// to the agent's context and blocks a tool call on a non-zero exit: the CLI
/// prints nothing and always exits 0. Timeout in seconds.
fn kiro_hooks(port: u16, cli: &Path) -> String {
    let command = format!(
        "{} hook --port {port} --agent kiro",
        hooks::command_path(cli)
    );
    let hooks: Vec<_> = KIRO_EVENTS
        .iter()
        .map(|event| {
            serde_json::json!({
                "name": format!("sessionglow-{event}"),
                "description": "Reports the session state to sessionglow on this computer.",
                "trigger": event,
                "action": { "type": "command", "command": command },
                "timeout": 5,
            })
        })
        .collect();
    let file = serde_json::json!({ "version": "v1", "hooks": hooks });
    serde_json::to_string_pretty(&file).expect("plain JSON") + "\n"
}

/// Grok Build CLI's events: Claude Code's names. It has no
/// `PermissionRequest`; `PermissionDenied` tells us nothing we show.
const GROK_EVENTS: [&str; 11] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Notification",
    "Stop",
    "StopFailure",
    "SubagentStart",
    "SubagentStop",
    "SessionEnd",
];

/// Our hooks file for Grok Build CLI: Claude Code's file shape, command
/// hooks, timeout in seconds. Exit 0 without output is "allow" for
/// `PreToolUse` and ignored elsewhere; anything that goes wrong fails open.
fn grok_hooks(port: u16, cli: &Path) -> String {
    let command = format!(
        "{} hook --port {port} --agent grok",
        hooks::command_path(cli)
    );
    let hooks: serde_json::Map<String, serde_json::Value> = GROK_EVENTS
        .iter()
        .map(|event| {
            let hook = serde_json::json!({ "type": "command", "command": command, "timeout": 5 });
            (
                (*event).to_owned(),
                serde_json::json!([{ "hooks": [hook] }]),
            )
        })
        .collect();
    let file = serde_json::json!({ "hooks": hooks });
    serde_json::to_string_pretty(&file).expect("plain JSON") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for agent in Agent::ALL {
            assert_eq!(Agent::parse(agent.name()), Some(agent));
        }
        assert_eq!(Agent::parse("other"), None);
    }

    #[test]
    fn copilot_file_has_one_hook_per_event_naming_itself() {
        let text = copilot_hooks(17360, Path::new(r"C:\Apps\sessionglow-cli.exe"));
        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["version"], 1);
        for event in COPILOT_EVENTS {
            let hook = &file["hooks"][event][0];
            assert_eq!(hook["exec"], r"C:\Apps\sessionglow-cli.exe");
            assert_eq!(hook["args"][6], event);
            assert_eq!(hook["args"][2], "17360");
        }
    }

    /// A scratch folder per test; never the user's real files.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sessionglow-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    const CLI: &str = r"C:\Apps\sessionglow-cli.exe";

    /// An agent with a file of our own: install writes it, uninstall removes
    /// it, and a file of the user's at that path is never touched.
    fn own_file_round_trip(agent: Agent) -> String {
        let dir = scratch(agent.name());
        let path = dir.join("hooks").join("ours.json");
        assert!(!agent.installed_at(&path));
        agent
            .install_at(&path, 17360, Some(Path::new(CLI)))
            .unwrap();
        agent
            .install_at(&path, 17360, Some(Path::new(CLI)))
            .unwrap();
        assert!(agent.installed_at(&path));
        let text = fs::read_to_string(&path).unwrap();
        agent.uninstall_at(&path).unwrap();
        assert!(!path.exists());

        fs::write(&path, "{ \"mine\": true }").unwrap();
        assert!(
            agent
                .install_at(&path, 17360, Some(Path::new(CLI)))
                .is_err()
        );
        agent.uninstall_at(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ \"mine\": true }");
        fs::remove_dir_all(&dir).unwrap();
        text
    }

    #[test]
    fn kiro_file_has_one_silent_command_hook_per_trigger() {
        let file: serde_json::Value =
            serde_json::from_str(&own_file_round_trip(Agent::Kiro)).unwrap();
        assert_eq!(file["version"], "v1");
        let hooks = file["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), KIRO_EVENTS.len());
        for (hook, event) in hooks.iter().zip(KIRO_EVENTS) {
            assert_eq!(hook["trigger"], event);
            assert_eq!(hook["action"]["type"], "command");
            assert_eq!(
                hook["action"]["command"],
                format!("{CLI} hook --port 17360 --agent kiro")
            );
            assert_eq!(hook["timeout"], 5);
        }
    }

    #[test]
    fn pi_extension_carries_the_port_and_registers_passive_events_only() {
        let text = own_file_round_trip(Agent::Pi);
        assert!(text.starts_with(PI_MARKER));
        assert!(text.contains("http://127.0.0.1:17360/hook?agent=pi"));
        // Events whose handlers can block or change what Pi does.
        for event in [
            "\"input\"",
            "\"tool_call\"",
            "\"before_",
            "\"session_before_",
        ] {
            assert!(!text.contains(&format!("pi.on({event}")), "{event}");
        }
    }

    #[test]
    fn grok_file_has_one_command_hook_per_event() {
        let file: serde_json::Value =
            serde_json::from_str(&own_file_round_trip(Agent::Grok)).unwrap();
        assert_eq!(file["hooks"].as_object().unwrap().len(), GROK_EVENTS.len());
        for event in GROK_EVENTS {
            assert_eq!(
                file["hooks"][event],
                serde_json::json!([{ "hooks": [{
                    "type": "command",
                    "command": format!("{CLI} hook --port 17360 --agent grok"),
                    "timeout": 5,
                }] }])
            );
        }
        // No hook that exists to decide something.
        assert!(file["hooks"].get("PermissionRequest").is_none());
    }

    /// An agent whose own file we merge into: the user's content survives
    /// install and uninstall, on disk.
    fn merged_file_round_trip(agent: Agent, original: &str) -> serde_json::Value {
        let dir = scratch(agent.name());
        let path = dir.join("config.json");
        fs::write(&path, original).unwrap();
        assert!(!agent.installed_at(&path));
        agent
            .install_at(&path, 17360, Some(Path::new(CLI)))
            .unwrap();
        agent
            .install_at(&path, 18000, Some(Path::new(CLI)))
            .unwrap();
        assert!(agent.installed_at(&path));
        let installed = hooks::read(&path).unwrap();
        agent.uninstall_at(&path).unwrap();
        assert!(!agent.installed_at(&path));
        // Same content and key order; the layout is serde's.
        let parsed: serde_json::Value = serde_json::from_str(original).unwrap();
        let expected = serde_json::to_string_pretty(&parsed).unwrap() + "\n";
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);

        // Invalid JSON is the user's to fix: refused and left alone.
        fs::write(&path, "{ not json").unwrap();
        assert!(
            agent
                .install_at(&path, 17360, Some(Path::new(CLI)))
                .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
        fs::remove_dir_all(&dir).unwrap();
        installed
    }

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/",
                $name
            ))
        };
    }

    #[test]
    fn cursor_gets_passive_hooks_next_to_the_users() {
        let original = fixture!("cursor_hooks_existing.json");
        let file = merged_file_round_trip(Agent::Cursor, original);
        let theirs: serde_json::Value = serde_json::from_str(original).unwrap();
        assert_eq!(file["version"], 1);
        assert_eq!(
            file["hooks"]["afterFileEdit"],
            theirs["hooks"]["afterFileEdit"]
        );
        assert_eq!(file["hooks"]["stop"][0], theirs["hooks"]["stop"][0]);
        // Cursor's entries are the handlers themselves, not groups.
        assert_eq!(
            file["hooks"]["stop"][1],
            serde_json::json!({
                "type": "command",
                "command": format!("{CLI} hook --port 18000 --agent cursor"),
                "timeout": 5,
            })
        );
        // Hooks that can block: a permission hook blocks the action on output
        // that is not valid JSON, and beforeSubmitPrompt can refuse the prompt.
        for event in [
            "preToolUse",
            "beforeShellExecution",
            "beforeMCPExecution",
            "beforeReadFile",
            "beforeSubmitPrompt",
            "subagentStart",
        ] {
            assert!(file["hooks"].get(event).is_none(), "{event}");
        }
    }

    #[test]
    fn antigravity_gets_one_hook_set_next_to_the_users() {
        let original = fixture!("antigravity_hooks_existing.json");
        let file = merged_file_round_trip(Agent::Antigravity, original);
        let theirs: serde_json::Value = serde_json::from_str(original).unwrap();
        assert_eq!(file["my-linter-hook"], theirs["my-linter-hook"]);
        assert_eq!(file["reminder"], theirs["reminder"]);
        assert_eq!(file.as_object().unwrap().len(), 3);
        let handler = serde_json::json!({
            "type": "command",
            "command": format!("{CLI} hook --port 18000 --agent antigravity"),
            "timeout": 5,
        });
        let ours = &file["sessionglow"];
        // Tool events take matcher groups, the others plain handler lists.
        assert_eq!(ours["Stop"], serde_json::json!([handler]));
        assert_eq!(ours["SessionStart"], serde_json::json!([handler]));
        assert_eq!(ours["PreInvocation"], serde_json::json!([handler]));
        let group = serde_json::json!([{ "matcher": "", "hooks": [handler] }]);
        assert_eq!(ours["PreToolUse"], group);
        assert_eq!(ours["PostToolUse"], group);

        // A hook set of the user's with our name is not replaced.
        let dir = scratch("antigravity-taken");
        let path = dir.join("hooks.json");
        let taken = r#"{ "sessionglow": { "Stop": [{ "command": "echo mine" }] } }"#;
        fs::write(&path, taken).unwrap();
        let agent = Agent::Antigravity;
        assert!(
            agent
                .install_at(&path, 17360, Some(Path::new(CLI)))
                .is_err()
        );
        agent.uninstall_at(&path).unwrap();
        let after: serde_json::Value = hooks::read(&path).unwrap();
        assert_eq!(
            after,
            serde_json::from_str::<serde_json::Value>(taken).unwrap()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn droid_gets_command_hooks_in_claude_codes_shape() {
        let original = fixture!("settings_existing.json");
        let file = merged_file_round_trip(Agent::Droid, original);
        let theirs: serde_json::Value = serde_json::from_str(original).unwrap();
        assert_eq!(file["hooks"]["Stop"][0], theirs["hooks"]["Stop"][0]);
        assert_eq!(file["permissions"], theirs["permissions"]);
        assert_eq!(
            file["hooks"]["Notification"],
            serde_json::json!([{ "hooks": [{
                "type": "command",
                "command": format!("{CLI} hook --port 18000 --agent droid"),
                "timeout": 5,
            }] }])
        );
        // Droid has no such event; it would report the key as unsupported.
        assert!(file["hooks"].get("PermissionRequest").is_none());
    }

    #[test]
    fn qwen_gets_background_command_hooks_without_a_shell() {
        let original = fixture!("settings_existing.json");
        let file = merged_file_round_trip(Agent::Qwen, original);
        let theirs: serde_json::Value = serde_json::from_str(original).unwrap();
        assert_eq!(file["hooks"]["Stop"][0], theirs["hooks"]["Stop"][0]);
        // Exec form: no shell and no quoting. `async`: Qwen does not wait
        // for it and takes no decision from it.
        assert_eq!(
            file["hooks"]["PermissionRequest"],
            serde_json::json!([{ "hooks": [{
                "type": "command",
                "command": CLI,
                "args": ["hook", "--port", "18000", "--agent", "qwen"],
                "name": "sessionglow",
                "timeout": 5,
                "async": true,
            }] }])
        );
        assert!(
            file["hooks"]["SessionEnd"][0]["hooks"][0]
                .get("async")
                .is_none()
        );
    }

    #[test]
    fn copilot_and_opencode_files_install_and_uninstall() {
        own_file_round_trip(Agent::Copilot);
        own_file_round_trip(Agent::Opencode);
    }

    #[test]
    fn plugin_carries_the_port_and_our_marker() {
        let plugin = opencode_plugin(17360);
        assert!(plugin.starts_with(PLUGIN_MARKER));
        assert!(plugin.contains("http://127.0.0.1:17360/hook?agent=opencode"));
        assert!(!plugin.contains("__PORT__"));
    }

    #[test]
    fn the_usage_mod_comes_and_goes_with_the_claude_connector() {
        let root = scratch("usage-mod");
        let settings = root.join("settings.json");
        fs::create_dir_all(&root).unwrap();
        fs::write(&settings, "{}").unwrap();
        let dir = mod_dir(&settings);
        write_mod(&dir, 17360).unwrap();
        write_mod(&dir, 18000).unwrap();
        let code = fs::read_to_string(dir.join("hooks/register.js")).unwrap();
        assert!(code.contains("http://127.0.0.1:18000/usage"), "{code}");
        Agent::Claude.uninstall_at(&settings).unwrap();
        assert!(!dir.exists());

        // A folder of the user's own with our name stays.
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), "mine").unwrap();
        assert!(write_mod(&dir, 17360).is_err());
        remove_mod(&dir).unwrap();
        assert!(dir.join("SKILL.md").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}

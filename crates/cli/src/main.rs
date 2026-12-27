//! sessionglow-cli: console companion. `serve` runs the core with the console
//! and Hue sinks; `test` sends a synthetic hook event to a running daemon;
//! `hue` sets up the bridge and the lamps.

use std::io::{Read, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use sessionglow_core::agents::set_usage;
use sessionglow_core::config::{self, Config};
use sessionglow_core::hue::{self, HueError, Light, Pairing, discovery};
use sessionglow_core::{Agent, ConsoleSink, DEFAULT_PORT, Daemon, Output, client, intake};

#[derive(Parser)]
#[command(version, about = "Ambient status lights for Claude Code sessions")]
struct Cli {
    /// Loopback port of the daemon (default: from the config file, 17360).
    #[arg(long, global = true)]
    port: Option<u16>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon in this console and print state changes.
    Serve,
    /// Put a test session into a state, without Claude Code.
    Test {
        state: TestState,
        /// Session id to use; different ids simulate parallel sessions.
        #[arg(long, default_value = "sessionglow-test")]
        session: String,
    },
    /// Set up the Hue Bridge and choose lamps.
    #[command(subcommand)]
    Hue(HueCommand),
    /// Install or remove the Claude Code hooks in settings.json.
    #[command(subcommand)]
    Hooks(HooksCommand),
    /// Show the daemon state, open sessions and whether the hooks are installed.
    Status,
    /// Switch the usage gauge on or off (it adds a small mod to Claude Code).
    Usage { switch: Switch },
    /// Forward a hook event from stdin to the daemon (used by command hooks).
    #[command(hide = true)]
    Hook {
        /// The agent that runs the hook, when it is not Claude Code.
        #[arg(long)]
        agent: Option<String>,
        /// The event name, for agents whose payload does not carry it.
        #[arg(long)]
        event: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Subcommand)]
enum HooksCommand {
    /// Connect an agent at user level; your other hooks and plugins are kept.
    Install {
        /// The agent's name, as `status` lists them.
        #[arg(long, default_value = "claude")]
        agent: String,
    },
    /// Remove exactly what `install` added.
    Uninstall {
        #[arg(long, default_value = "claude")]
        agent: String,
        /// Disconnect every agent; the uninstaller runs this.
        #[arg(long, conflicts_with = "agent")]
        all: bool,
    },
}

#[derive(Subcommand)]
enum HueCommand {
    /// Find bridges on the local network.
    Discover,
    /// Pair with a bridge; you will be asked to press its link button.
    Pair {
        /// Bridge IP address; found automatically when left out.
        host: Option<String>,
    },
    /// List lamps by room; [x] marks the ones sessionglow drives.
    Lights,
    /// Choose the lamps to drive, by name or id. No names: drive none.
    Select { lamps: Vec<String> },
    /// Blink a lamp to see which one it is.
    Identify { lamp: String },
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "snake_case")]
enum TestState {
    Idle,
    Thinking,
    Working,
    NeedsInput,
    Done,
    Error,
    Compacting,
    RateLimited,
    PlanReady,
    /// End the test session.
    End,
}

impl TestState {
    /// The hook event that puts a session into this state.
    fn hook_event(self) -> &'static str {
        match self {
            TestState::Idle => "Interrupt",
            TestState::Thinking => "UserPromptSubmit",
            TestState::Working => "PreToolUse",
            TestState::NeedsInput | TestState::PlanReady => "PermissionRequest",
            TestState::Done => "Stop",
            TestState::Error | TestState::RateLimited => "StopFailure",
            TestState::Compacting => "PreCompact",
            TestState::End => "SessionEnd",
        }
    }
}

type Outcome = Result<(), String>;

fn main() -> ExitCode {
    // A hook must never fail inside the agent, not even on arguments this
    // version does not know: some agents read a non-zero exit as "deny".
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(_) if std::env::args().nth(1).as_deref() == Some("hook") => return ExitCode::SUCCESS,
        Err(e) => e.exit(),
    };
    if let Command::Hook { agent, event } = &cli.command {
        // Runs inside the agent: never fail, never print, never wait long.
        let mut path = match agent.as_deref().and_then(Agent::parse) {
            Some(agent) => format!("/hook?agent={}", agent.name()),
            None => "/hook".to_owned(),
        };
        if let Some(event) = event
            .as_deref()
            .filter(|e| e.chars().all(char::is_alphanumeric))
        {
            path += &format!("&event={event}");
        }
        let mut event = String::new();
        if std::io::stdin().read_to_string(&mut event).is_ok() {
            let _ = client::request(cli.port.unwrap_or(DEFAULT_PORT), "POST", &path, &event);
        }
        // Gemini CLI, Cursor and Antigravity parse a hook's output as JSON:
        // an empty object is "no decision".
        if matches!(agent.as_deref(), Some("gemini" | "cursor" | "antigravity")) {
            println!("{{}}");
        }
        return ExitCode::SUCCESS;
    }
    let config = match cli.command {
        // Needs no settings, so broken ones must not keep the hooks in place.
        Command::Hooks(HooksCommand::Uninstall { .. }) => Ok(Config::default()),
        _ => Config::load(&config::config_path()),
    };
    let result = config.and_then(|config| {
        let port = cli.port.unwrap_or(config.server.port);
        match cli.command {
            Command::Serve => serve(port, &config),
            Command::Test { state, session } => test(port, state, &session),
            Command::Hue(command) => hue(command, config),
            Command::Hooks(command) => install_hooks(command, port),
            Command::Status => status(port),
            Command::Usage { switch } => usage(switch, port),
            Command::Hook { .. } => Ok(()),
        }
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn serve(port: u16, config: &Config) -> Outcome {
    let mut outputs = vec![Output::all(ConsoleSink)];
    match hue::spawn_all(config) {
        Ok(sinks) if sinks.is_empty() => {
            println!("hue: off or no lamps selected (see: sessionglow-cli hue --help)");
        }
        Ok(sinks) => {
            println!("hue: driving lamps in {} group(s)", sinks.len());
            outputs.extend(
                sinks
                    .into_iter()
                    .map(|(scope, sink)| Output::scoped(scope, sink)),
            );
        }
        Err(e) => println!("hue: off, {e}"),
    }
    for (scope, sink) in sessionglow_core::lifx::spawn_all(config) {
        outputs.push(Output::scoped(scope, sink));
    }
    // Declared before the runtime: dropping it last lets the Hue sink finish restoring.
    let mut daemon = Daemon::new(config.session(), outputs);
    daemon.set_quiet_hours(config.quiet_hours.window());
    daemon.set_escalation(config.escalation.clone());
    let daemon = Arc::new(Mutex::new(daemon));
    tokio::runtime::Runtime::new()
        .map_err(|e| e.to_string())?
        .block_on(async {
            let listener = intake::bind(port)
                .await
                .map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e}"))?;
            println!("SessionGlow listening on http://127.0.0.1:{port}/hook (Ctrl+C to stop)");
            intake::serve(listener, daemon.clone())
                .await
                .map_err(|e| e.to_string())
        })
}

fn test(port: u16, state: TestState, session: &str) -> Outcome {
    let cwd = std::env::current_dir()
        .ok()
        .map(|dir| dir.to_string_lossy().into_owned());
    let body = serde_json::json!({
        "session_id": session,
        "hook_event_name": state.hook_event(),
        "cwd": cwd,
        "tool_name": matches!(state, TestState::PlanReady).then_some("ExitPlanMode"),
        "error": matches!(state, TestState::RateLimited).then_some("rate_limit"),
    })
    .to_string();
    match client::request(port, "POST", "/hook", &body) {
        Ok((200, _)) => {
            println!("sent {} for session {session}", state.hook_event());
            Ok(())
        }
        Ok((code, _)) => Err(format!("daemon answered HTTP {code}")),
        Err(e) => Err(format!(
            "no daemon on 127.0.0.1:{port} ({e}). Start one with: sessionglow-cli serve"
        )),
    }
}

fn install_hooks(command: HooksCommand, port: u16) -> Outcome {
    let agent = |name: &str| {
        Agent::parse(name).ok_or_else(|| {
            let names: Vec<_> = Agent::ALL.iter().map(|a| a.name()).collect();
            format!("agent must be one of: {}", names.join(", "))
        })
    };
    match command {
        HooksCommand::Install { agent: name } => {
            let cli = std::env::current_exe().map_err(|e| e.to_string())?;
            let path = agent(&name)?.install(port, Some(&cli))?;
            println!("{name}: connected through {}", path.display());
            let hint = match agent(&name)? {
                Agent::Claude => "applies to Claude Code sessions started from now on",
                Agent::Codex => {
                    "trust the new hooks once: Settings, Hooks in the Codex app, or /hooks in the Codex CLI"
                }
                Agent::Opencode => "OpenCode loads the plugin by itself",
                Agent::Copilot => "applies to Copilot CLI sessions started from now on",
                Agent::Gemini => "applies to Gemini CLI sessions started from now on",
                Agent::Kiro => "applies to Kiro CLI (version 3) sessions started from now on",
                Agent::Pi => "applies to Pi sessions started from now on (or after /reload)",
                Agent::Grok => "applies to Grok Build CLI sessions started from now on",
                Agent::Cursor => "applies to Cursor desktop sessions started from now on",
                Agent::Antigravity => "applies to Antigravity conversations started from now on",
                Agent::Droid => "applies to Droid sessions started from now on",
                Agent::Qwen => "applies to Qwen Code sessions started from now on",
            };
            println!("{hint}");
        }
        HooksCommand::Uninstall { all: true, .. } => {
            Agent::uninstall_all()?;
            println!("every agent is disconnected");
        }
        HooksCommand::Uninstall { agent: name, .. } => {
            let path = agent(&name)?.uninstall()?;
            println!("{name}: removed from {}", path.display());
        }
    }
    Ok(())
}

fn usage(switch: Switch, port: u16) -> Outcome {
    let on = matches!(switch, Switch::On);
    set_usage(on.then_some(port))?;
    println!("usage gauge: {}", if on { "on" } else { "off" });
    Ok(())
}

fn status(port: u16) -> Outcome {
    match client::request(port, "GET", "/status", "") {
        Ok((200, body)) => {
            let status: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| e.to_string())?;
            println!("daemon:  running on port {port}");
            println!("state:   {}", status["state"].as_str().unwrap_or("?"));
            let sessions = status["sessions"].as_array().cloned().unwrap_or_default();
            println!("sessions: {}", sessions.len());
            for session in sessions {
                println!(
                    "  {:<28} {:<12} {}",
                    session["project"].as_str().unwrap_or("?"),
                    session["state"].as_str().unwrap_or("?"),
                    session["agent"].as_str().unwrap_or("claude")
                );
            }
        }
        _ => println!("daemon:  not running on port {port}"),
    }
    for agent in Agent::ALL {
        let state = if agent.installed() {
            "connected".to_owned()
        } else {
            format!(
                "not connected (run: sessionglow-cli hooks install --agent {})",
                agent.name()
            )
        };
        println!("{:<13}{state}", format!("{}:", agent.name()));
    }
    Ok(())
}

fn hue(command: HueCommand, mut config: Config) -> Outcome {
    match command {
        HueCommand::Discover => {
            let found = discovery::discover();
            if found.is_empty() {
                return Err("no bridge found; if you know its IP: hue pair <ip>".into());
            }
            for bridge in found {
                println!("{}  {}", bridge.host, bridge.id.as_deref().unwrap_or("?"));
            }
            Ok(())
        }
        HueCommand::Pair { host } => pair(host, config),
        HueCommand::Lights => {
            let bridge = config.hue_client()?;
            let lights = bridge.lights().map_err(text)?;
            let groups = bridge.groups(&lights).map_err(text)?;
            let rooms: Vec<_> = groups.iter().filter(|g| !g.is_zone).collect();
            let print = |light: &Light| {
                let mark = if config.hue.lights.contains(&light.id) {
                    "x"
                } else {
                    " "
                };
                let kind = if light.supports_color() {
                    "colour"
                } else if light.dimmable() {
                    "white, effects only"
                } else {
                    "on/off only, skipped"
                };
                let power = if light.on.on { "on" } else { "off" };
                println!(
                    "  [{mark}] {:<28} {power:<3}  {kind:<20} {}",
                    light.metadata.name, light.id
                );
            };
            for room in &rooms {
                println!("{}", room.name);
                lights
                    .iter()
                    .filter(|l| room.lights.contains(&l.id))
                    .for_each(print);
            }
            let homeless: Vec<_> = lights
                .iter()
                .filter(|l| !rooms.iter().any(|r| r.lights.contains(&l.id)))
                .collect();
            if !homeless.is_empty() {
                println!("No room");
                homeless.into_iter().for_each(print);
            }
            Ok(())
        }
        HueCommand::Select { lamps } => {
            let lights = config.hue_client()?.lights().map_err(text)?;
            let chosen: Vec<&Light> = lamps
                .iter()
                .map(|name| find(&lights, name))
                .collect::<Result<_, _>>()?;
            for light in chosen.iter().filter(|l| !l.supports_color()) {
                println!(
                    "note: {} has no colour; it shows brightness and effects only",
                    light.metadata.name
                );
            }
            config.hue.lights = chosen.iter().map(|l| l.id.clone()).collect();
            config.save(&config::config_path())?;
            println!("driving {} lamp(s); restart `serve` to apply", chosen.len());
            Ok(())
        }
        HueCommand::Identify { lamp } => {
            let bridge = config.hue_client()?;
            let lights = bridge.lights().map_err(text)?;
            bridge.identify(find(&lights, &lamp)?).map_err(text)
        }
    }
}

fn pair(host: Option<String>, mut config: Config) -> Outcome {
    let host = match host {
        Some(host) => host,
        None => {
            println!("looking for a bridge...");
            let mut found = discovery::discover();
            match found.len() {
                0 => return Err("no bridge found; pass its IP: hue pair <ip>".into()),
                1 => found.remove(0).host,
                _ => {
                    let hosts: Vec<_> = found.into_iter().map(|b| b.host).collect();
                    return Err(format!(
                        "several bridges found ({}); pick one: hue pair <ip>",
                        hosts.join(", ")
                    ));
                }
            }
        }
    };
    let pairing = Pairing::new(&host).map_err(text)?;
    let device = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "pc".into());
    println!("Press the round link button on the bridge at {host}.");
    let mut key = None;
    for seconds_left in (1..=30).rev() {
        match pairing.try_pair(&device) {
            Ok(k) => {
                key = Some(k);
                break;
            }
            Err(HueError::LinkButtonNotPressed) => {
                print!("\r  waiting, {seconds_left:2} s left ");
                let _ = std::io::stdout().flush();
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(e) => return Err(text(e)),
        }
    }
    println!();
    let key = key.ok_or("the link button was not pressed in time; run the command again")?;
    let bridge_id = pairing.bridge_id().map_err(text)?;
    let certificate = pairing
        .certificate()
        .ok_or("the bridge did not present a certificate")?;
    let cert_path = config::bridge_cert_path();
    config::write_private(&cert_path, &certificate)
        .map_err(|e| format!("{}: {e}", cert_path.display()))?;
    let in_store = config.set_hue_key(&bridge_id, &key);
    config.hue.bridge_id = Some(bridge_id);
    config.hue.bridge_host = Some(host);
    config.save(&config::config_path())?;
    println!(
        "paired. Key stored in {}. Next: sessionglow-cli hue lights",
        if in_store {
            "the OS credential store"
        } else {
            "the config file (no credential store available)"
        }
    );
    Ok(())
}

/// Find a lamp by id or by name (case-insensitive).
fn find<'a>(lights: &'a [Light], wanted: &str) -> Result<&'a Light, String> {
    let matches: Vec<_> = lights
        .iter()
        .filter(|l| l.id == wanted || l.metadata.name.eq_ignore_ascii_case(wanted))
        .collect();
    match matches.as_slice() {
        [light] => Ok(light),
        [] => Err(format!("no lamp named {wanted:?}; see: hue lights")),
        _ => Err(format!("several lamps are named {wanted:?}; use the id")),
    }
}

fn text(e: HueError) -> String {
    e.to_string()
}

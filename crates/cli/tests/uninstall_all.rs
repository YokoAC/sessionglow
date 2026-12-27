//! What the Windows uninstaller runs. Against a scratch home folder, in a cleared
//! environment: nothing may lead to the real settings of an agent.

use std::path::Path;
use std::process::{Command, Output};
use std::{env, fs};

fn cli(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sessionglow-cli"))
        .args(args)
        .env_clear()
        .envs(env::var_os("SystemRoot").map(|root| ("SystemRoot", root)))
        .envs(["USERPROFILE", "HOME", "APPDATA", "XDG_CONFIG_HOME"].map(|var| (var, home)))
        .output()
        .unwrap()
}

#[test]
fn every_agent_is_disconnected_and_nothing_else_changes() {
    let home = env::temp_dir().join(format!("sessionglow-all-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    let file = |path: &str, text: &str| {
        let path = home.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    };
    let claude = file(".claude/settings.json", "{\"model\":\"opus\"}");
    for agent in ["claude", "codex", "pi", "gemini"] {
        let done = cli(&home, &["hooks", "install", "--agent", agent]);
        assert!(done.status.success(), "{agent}: {done:?}");
    }
    let pi = home.join(".pi/agent/extensions/sessionglow.ts");
    assert!(pi.exists());
    // Never connected: not even the layout may change.
    let theirs = "{\"hooks\":{},   \"model\":\"x\"}";
    let droid = file(".factory/settings.json", theirs);
    // Neither a file we cannot read nor broken settings of our own stop the rest.
    let codex = file(".codex/hooks.json", "{ not json");
    file("sessionglow/config.toml", "not toml [");

    let done = cli(&home, &["hooks", "uninstall", "--all"]);
    assert!(!done.status.success(), "the unreadable file is reported");
    let said = String::from_utf8_lossy(&done.stderr).into_owned();
    assert!(said.contains("hooks.json"), "{said}");

    let left = fs::read_to_string(claude).unwrap();
    assert!(left.contains("opus") && !left.contains("sessionglow"));
    let left = fs::read_to_string(home.join(".gemini/settings.json")).unwrap();
    assert!(!left.contains("sessionglow"), "{left}");
    assert!(!pi.exists());
    assert_eq!(fs::read_to_string(droid).unwrap(), theirs);
    assert_eq!(fs::read_to_string(codex).unwrap(), "{ not json");
    assert!(!home.join(".qwen").exists(), "nothing new appears");
    fs::remove_dir_all(&home).unwrap();
}

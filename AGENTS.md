# SessionGlow

Ambient status lights for coding-agent sessions. `SPEC.md` is the source of truth; `docs/design/` holds the UI mockups (reference only, the `.dc.html` files do not run).

## Commands

Run from the repository root. Windows first; needs Rust (MSVC toolchain) and the Microsoft C++ Build Tools.

```powershell
cargo build --workspace
cargo test --workspace
cargo fmt --all            # check only: cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

The app (`app/`) needs Node. The Rust build embeds `app/ui/dist`, so build the UI once before any `cargo` command that touches the workspace:

```powershell
npm --prefix app install
npm --prefix app run build
npm --prefix app run check      # svelte-check, must report 0 errors and 0 warnings
npm --prefix app run tauri dev  # run the app with hot reload
npm --prefix app run dev        # UI alone in a browser, with sample data (ui/src/lib/mock.ts)
npm --prefix app run installer  # release build and NSIS installer, in target/release/bundle/nsis
```

Try it without Claude Code (two consoles):

```powershell
cargo run -p sessionglow-cli -- serve
cargo run -p sessionglow-cli -- test needs_input
```

Hue setup from the console:

```powershell
cargo run -p sessionglow-cli -- hue pair
cargo run -p sessionglow-cli -- hue lights
cargo run -p sessionglow-cli -- hue select "Desk lamp"
```

Hooks (writes the user-level `settings.json`; set `CLAUDE_CONFIG_DIR` to a scratch folder when testing):

```powershell
cargo run -p sessionglow-cli -- hooks install
cargo run -p sessionglow-cli -- status
cargo run -p sessionglow-cli -- hooks uninstall
```

Other agents: `hooks install --agent codex` (set `CODEX_HOME` to a scratch folder when testing) `--agent opencode` (writes under the home folder; set `USERPROFILE` to a scratch folder when testing) `--agent copilot` (set `COPILOT_HOME` to a scratch folder when testing) `--agent gemini` (set `SESSIONGLOW_GEMINI_DIR` to a scratch folder when testing) and `--agent kiro` (`SESSIONGLOW_KIRO_DIR`), `--agent pi` (`SESSIONGLOW_PI_DIR`), `--agent grok` (`GROK_HOME`), `--agent cursor` (`SESSIONGLOW_CURSOR_DIR`), `--agent antigravity` (`SESSIONGLOW_GEMINI_DIR`), `--agent droid` (`SESSIONGLOW_FACTORY_DIR`), `--agent qwen` (`SESSIONGLOW_QWEN_DIR`).

All four checks (build, test, fmt, clippy) must pass before a commit.

## Layout

- `crates/core`: library, no Tauri dependency. `intake` (HTTP hook endpoint), `session` (registry, state machine, timeouts), `aggregate`, `sink`, `daemon` (wires them), `client` (CLI to daemon), `config` (TOML file, credential store), `hooks` (settings.json install/uninstall), `hue` (CLIP v2 client, discovery, pairing, lamp sink).
- `crates/cli`: `sessionglow-cli` console binary.
- `crates/core/src/wled`: WLED lamp system (JSON API client, mDNS discovery, own driver and sink, mock device). UI in `app/ui/src/lib/lamps/Wled.svelte`; lamps of all systems are read and ticked through `app/ui/src/lib/lamps/store.svelte.ts`.
- `tests/fixtures`: hook payloads and mock bridge responses (`hue/`) used by the unit tests.
- `app/src-tauri`: Tauri shell (tray, window, commands). Thin: it calls the core and holds no logic of its own.
- `app/src-tauri/src/screen.rs`: the state on the PC's own screen (click-through window, taskbar flash). It must never take the keyboard focus.
- To try the real app beside an installed one: build with `npx tauri build --debug --no-bundle --config '{"identifier":"dev.sessionglow.scratch"}'` in `app/`, and start it with `APPDATA` set to a scratch folder whose config has another port.
- `docs/video`: the intro video, made from the real UI build with scripted sessions. Chrome draws the app's screens, Blender films them in a 3D room (`room.py`), Chrome adds the texts; the head of `render.mjs` lists all commands, `times.json` holds the cues for picture and sound. `docs/img/glow.webp` in the README is cut from the same pictures.
- `app/ui`: settings UI (Svelte 5, TypeScript, Vite). `src/lib/api.ts` is the only door to Rust; `store.svelte.ts` holds the shared state.

## Conventions

- `@tauri-apps/api` stays at 2.11 to match the `tauri` crate, which the workspace `rust-version` holds there.
- All logic lives in the core. Hooks, CLI and UI stay thin.
- Privacy: read only `session_id`, `hook_event_name`, `cwd`, `agent_id`, `agent_type`, `notification_type` from a payload; `tool_name` and `error` are only compared with one fixed value each and dropped (SPEC section 5). The opt-in usage gauge reads percentages and reset times through our Claude Code mod (`crates/core/src/claude-mod.js`), nothing else (SPEC section 5b); the mod must never call anything but `$.session.usage`, `$.session.id` and `$.http.fetch` to the loopback port, and `claude plugin validate <folder>` lists its calls. Never store or log prompts, tool inputs or transcripts. Logs carry event name, session id prefix and state only. Never log the Hue key.
- Govee lamps (`crates/core/src/govee`) are the one more exception to the network rule below: UDP on the user's own network to the devices they selected (multicast scan to `239.255.255.250:4001`, answers on port 4002, commands to port 4003). No Govee cloud, no account, no key.
- Network: listen on `127.0.0.1` only; reject non-loopback `Host` and any `Origin`. No outbound traffic except the Hue Bridge (and `discovery.meethue.com` during discovery).
- Network, updates: one request to `api.github.com`, only when the user clicks "Check for updates". Never automatic, never download or install.
- Network, Home Assistant: also the one address the user entered for their own Home Assistant (`homeassistant`), with their token; redirects are not followed. Not yet tried with a real device.
- WLED: plain HTTP to the devices the user added under `[wled]`, on the local network only; `_wled._tcp` mDNS during discovery. No cloud, no account.
- Network, IKEA: the Dirigera hub on the user's own network, port 8443, is the only other peer. No IKEA cloud, no account.
- LIFX: bulbs on the user's own network over the LAN protocol only (UDP port 56700, broadcast for the search); never the LIFX cloud API. Code in `crates/core/src/lifx`, tested against `lifx::mock`.
- Nanoleaf: only devices the user paired, on the local network (HTTP, port 16021, mDNS `_nanoleafapi._tcp`). The token is part of the URL: never log a URL. No Nanoleaf cloud.
- The daemon must never block Claude Code: answer hooks with an empty 200, fast. The CLI's `hook` command prints nothing and exits 0 whatever happens, also on arguments it does not know.
- Time-dependent logic takes `Instant` (and the local minute of the day, for quiet hours) as a parameter so tests do not sleep.
- An `Output` is a sink plus the sessions it follows (`None` = all, or a project folder). The daemon calls a sink only when its own state changes.
- Hue code is blocking and runs on its own thread (`HueSink`). Never create or drop a `reqwest::blocking` client inside the tokio runtime.
- Lamp logic goes in `hue::sink::Driver` (no threads, no clock) and is tested with a fake `Bridge`; HTTP shapes are tested against `hue::mock`.
- The bridge is trusted by its pinned certificate only. Never add a "skip verification" path.
- State is never shown by colour alone (console, tray, UI).
- UI look: tokens in `app/ui/src/app.css` come from `docs/design/README.md`; follow the mockups for layout and copy. Touch targets at least 44 px, sentence case, visible keyboard focus, reduced motion respected. No network fonts or assets: everything is bundled.
- Bridge calls from Tauri commands go through `blocking(...)`; sinks are swapped with `rebuild_sinks` (old sink dropped first, so lamps are restored before the new snapshot).
- New event or state: update the mapping table in SPEC section 5, add a fixture, add a test.
- `settings.json` belongs to the user: merge, never overwrite; tests must never touch the real file. The same holds for Codex's `hooks.json` and the OpenCode plugins folder.
- A new agent goes through `agents::Agent` (install, uninstall, installed) and posts to `/hook?agent=<name>`; its event names get rows in SPEC section 5a, a fixture and a test.
- When trying things by hand, never run a second sessionglow against the real config folder: set `APPDATA` to a scratch folder, or it will restore and drive the lamps the running app owns.
- Commit locally in small steps. Do not push or add a remote unless asked.
- Name: "SessionGlow" in every text people see; lowercase `sessionglow` for technical names (executables, folders, credential service, hook and plugin names, identifier). Never rename those: installed copies and hooks are found by them.
- App icon: `app/src-tauri/app-icon.png`, and `app-icon-small.png` (bolder) for sizes up to 48 px. `npx tauri icon` knows only one source, so redo the small sizes in `icon.ico`, `32x32.png`, `Square30x30Logo.png` and `Square44x44Logo.png` afterwards.
- Trademark: no "Claude" or "Hue" in the product name; keep the README disclaimer (SPEC section 13).

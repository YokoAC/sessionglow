# How SessionGlow is designed

The name is written "SessionGlow" wherever people see it. Technical names stay lowercase `sessionglow`: executables, config folder, credential service, hook and plugin names, identifier.

**VERIFIED** marks what was confirmed against a source or a device, **UNVERIFIED** what was not. Where a section says "not yet tried with a real device", reports are welcome.

## 1. Goal

Show the state of running coding-agent sessions on smart lamps: red when input is needed, blue while the agent works, green when it is finished. The user picks which lamps take part. Everything runs locally: no cloud, no account, no telemetry.

## 2. Scope

- Discover and pair lamp systems on the local network; let the user select the lamps to drive.
- Receive hook events from coding agents and derive a state per session.
- Aggregate several parallel sessions into one state per lamp.
- Restore each lamp's previous state when sessions end or the tool is paused.
- One-click install and uninstall of the hooks.
- Windows first; the code stays portable to macOS and Linux.

## 3. Out of scope

- Changing the desktop wallpaper or application backgrounds.
- Hue Entertainment streaming and the cloud or remote APIs of any lamp maker.

## 4. Architecture

```
Coding-agent session(s)
   | hooks (HTTP POST, JSON)
   v
sessionglow.exe (Tauri app, runs in the background)
   - event intake      POST /hook on 127.0.0.1:<port>
   - session registry  state per session_id
   - aggregator        one state per sink target
   - sinks             lamp systems, tray icon, PC screen
   - settings window   lamp picker, state editor, sessions (Tauri webview)
   |
   v
Lamps and hubs on the local network
```

One long-running process. Hooks stay dumb: they only forward the event. All logic lives in the app's Rust core (called "the daemon" below).

### Stack

Rust with Tauri 2. Reasons: native settings window, tray icon, Windows installer come with the framework; small binary; no runtime to install.

- **Core** (plain Rust library, no Tauri dependency): intake, session state machine, aggregator, sinks, Hue client, config. Fully unit-testable and reusable by the CLI.
- **App** (Tauri): tray icon, settings window, autostart, single-instance guard. Calls the core through Tauri commands and polls it once a second; the settings UI does not use HTTP.
- **CLI** (small separate console binary): `sessionglow-cli hook | test | status | hooks install`. A Windows GUI executable cannot print to a console cleanly, hence the second binary.
- **Frontend**: TypeScript with Vite and Svelte 5.

`hues` is unmaintained, so the CLIP v2 client is our own, on `reqwest`.

Build prerequisites on Windows: Rust via rustup with the MSVC toolchain, and Microsoft C++ Build Tools ("Desktop development with C++"). Installer: NSIS (per-user, no admin rights) is preferred over MSI.

Windows notes: Tauri needs the WebView2 runtime (ships with Windows 11; the installer bootstraps it elsewhere). The installer is not signed, so Windows shows a SmartScreen warning.

## 5. Claude Code integration

### Transport

Use command hooks in exec form: `"command": "<path>\\sessionglow-cli.exe", "args": ["hook", "--port", "N"], "async": true, "timeout": 2`. The CLI reads the event from stdin and posts it to `http://127.0.0.1:<port>/hook`. It prints nothing and always exits 0, so a closed app is silent, and `async` means Claude Code never waits for it.

HTTP hooks, used up to 0.1.0, are not used any more: with the app closed every connection is refused, and Claude Code shows the user a notice for it ("A hook gave no usable answer, so it didn't check this action", seen 2026-12-24). There is no option to silence that.

**VERIFIED** (hooks reference, 2026-12-24, unless noted):

- Exec form (`args`) runs without a shell, so there is no difference between Git Bash and PowerShell; it needs a real `.exe`, which the CLI binary is.
- `async: true` runs the hook in the background; it cannot block or decide anything. It is ignored on `Interrupt`, which then waits for the CLI. The reference does not say whether a background hook survives the end of the session, so `SessionEnd` is installed without it.
- `SessionEnd` hooks have a default timeout of 1.5 s.
- Order of background hooks: not documented. Measured on Windows (2026-12-24): one call takes about 25 ms, and two calls started 0 to 120 ms apart arrived in order 240 times out of 240. A swap would show a wrong state until the next event.
- The daemon creates a session on its first event of any kind and does not depend on `SessionStart`.

Hooks go into `~/.claude/settings.json` (user level) so all projects are covered. The installer must merge, not overwrite, and must remove only its own entries on uninstall. Our hooks are recognised by the executable name plus the `hook` argument; HTTP hooks of an older version by their header `X-Sessionglow: 1`. The file is written through a temporary file, keeps its permissions, and is never touched when it is not valid JSON or, on uninstall, when nothing of ours is in it. Uninstalling the app disconnects every agent (`hooks uninstall --all`, `app/src-tauri/installer.nsh`); an update runs the same uninstaller and must leave them connected.

### Event to state mapping

| Hook event | Matcher | New session state |
|---|---|---|
| `SessionStart` | | `idle` if the session is new, otherwise unchanged (it also fires on resume and compaction) |
| `UserPromptSubmit` | | `thinking` |
| `PreToolUse` | | `working` |
| `PostToolUse`, `PostToolUseFailure` | | `thinking` (also clears `needs_input` after a permission was granted) |
| `PermissionRequest` | | `needs_input`; `plan_ready` when the tool is `ExitPlanMode` |
| `Notification` | `permission_prompt`, `elicitation_dialog`, `elicitation_url_dialog`, `agent_needs_input` | `needs_input` |
| `Notification` | `idle_prompt` | no change by default (configurable: `idle_prompt_needs_input`), because `done` has been shown by then |
| `Elicitation` | | `needs_input` |
| `ElicitationResult` | | `thinking` |
| `Stop` | | `done` |
| `StopFailure` | | `error`; `rate_limited` when `error` is `rate_limit` |
| `PreCompact` | | `compacting` (not for a subagent) |
| `PostCompact` | | `thinking` if the compaction interrupted a turn, else `idle` |
| `Interrupt` (v2.1.335+) | | `idle` |
| `SessionEnd` | | session removed |

**VERIFIED** `Notification` semantics (the type is in the payload field `notification_type`):

- `permission_prompt`: a permission prompt has waited about six seconds. `PermissionRequest` fires immediately, so it is the primary signal and this is the backup.
- `idle_prompt`: Claude finished about 60 seconds ago and the user has not typed since. By then `done` has already decayed to `idle`.
- `elicitation_dialog` / `elicitation_url_dialog`: an MCP form or URL request has waited about six seconds.
- `agent_needs_input`: a background session starts waiting for input while agent view is open. The docs give no minimum version for this case (v2.1.248 for a teammate's setup question).
- All other types (`auth_success`, `agent_completed`, `quota_auto_resume_*`, ...) are ignored.

`agent_id` and `agent_type` are present when the hook fires inside a subagent or in-process teammate. Unknown event names are ignored, so installing extra hooks is harmless.

Fields used from the payload: `session_id`, `hook_event_name`, `cwd`, `agent_id`, `agent_type` (the subagent's label on the Sessions screen, cut to 40 characters), and the notification type. Two more are compared with one fixed value and dropped on the spot, only the yes or no is kept: `tool_name` (is it `ExitPlanMode`?) and `error` (is it `rate_limit`?). Nothing else is read or stored; prompts, tool inputs and transcripts are discarded.

### Plan ready, rate limited, compacting

- `plan_ready` waits for the user like `needs_input`: same escalation, notification and place near the top of the priority. The `permission_prompt` notification that follows six seconds later does not turn it into `needs_input`. The plan tool is recognised from the payload, never by a hook matcher: naming `ExitPlanMode` in a matcher makes Claude Code skip its plan sidebar (hooks reference, checked 2026-12-22).
- `compacting` ends with `PostCompact`, with any other event, or after five minutes when the end was never reported.
- A connection made by an older version (without `PreCompact` and `PostCompact`, or with HTTP hooks) keeps working and is shown as "update available" on the Connectors page (`hooks::is_outdated`); `settings.json` is only changed when the user clicks Update.
- Only Claude Code reports these three so far (Qwen Code: `rate_limited` too, it shares the payload).

### Subagents and history

Events that carry `agent_id` still count for the session and also update a subagent entry inside it. `SubagentStart` creates the entry, `SubagentStop` removes it; both are installed. A session's subagents are cleared when its turn ends (finished, idle or error) and after `stale_after` without events. A subagent is labelled with its `agent_type` (for example "Explore"), or numbered when the agent gives none.

An open approval stays `needs_input` (or `plan_ready`) while other agents of the session go on working: a tool event switches the session back to `thinking` or `working` only when it comes from the agent that asked (same `agent_id`, or none for the main agent), and with several open approvals only after the last one. A new prompt, the turn's end and an error always count. When only a notification reported the prompt, nobody knows who asked, and any tool event ends the wait. Limit: a parallel tool of the asking agent itself looks like the answer; telling them apart would need `tool_use_id`, which we do not read.

Each session keeps its last 120 state changes (state and time only) in memory for the Sessions timeline. Nothing is written to disk.

### Projects and grouping

A session's project is the git repository around its `cwd`, not the folder itself: `cwd` follows every `cd` (a session that moved into `src/lib` used to be listed as "lib"), and a session in a linked git worktree runs in a folder with another name. When a session's `cwd` changes, the daemon walks up from it to the nearest folder holding `.git`. If `.git` is a file whose `gitdir:` line names `<main>/.git/worktrees/<name>`, the project is the main checkout and the worktree's folder name is kept as the session's label. Outside a repository the project is `cwd` as before.

This is a local file check (does `.git` exist; read the one-line `.git` file, at most 4 KB), not payload data, and it runs no git process. The paths stay in memory. `/status` gains two fields per session, added to the existing ones: `group`, an opaque hash equal for all sessions of one project (same repository, else same folder, else the session alone), and `worktree`, the worktree folder's name when there is one. No path is exposed.

Several sessions in one folder are separate sessions with their own `session_id` and stay separate entries; the Sessions screen shows them under one project. A session started by another session (for example by the desktop app) is also a session of its own. The payload has no field that names the starting session (hooks reference checked 2026-12-22), so a parent and child link cannot be shown; grouping is by project only.

### Session lifecycle rules

- `done` decays to `idle` after a configurable time (default 30 s). With "Finished stays lit until seen" (section 6) it waits for the user instead.
- A session with no events for a configurable time (default 30 min) is dropped, to cover crashes where `SessionEnd` never arrives. A session that waits for the user sends nothing, so it is kept for 12 hours.
- `PreToolUse` is frequent: the daemon must deduplicate so an unchanged state causes no bridge call.

### 5a. Other coding agents

Both adapters post to the same endpoint as Claude Code, with `?agent=codex` or `?agent=opencode`; the daemon keeps the agent name per session and shows it in the session list. OpenCode was confirmed with the real desktop app (December 2026: session listed, thinking and working seen; needs input and error not yet seen). Codex was confirmed with the real desktop app on Windows (December 2026: hooks trusted under Settings, Hooks; session listed). Sources: learn.chatgpt.com/docs/hooks, opencode.ai/docs/plugins.

**Codex (OpenAI).** Hooks in `~/.codex/hooks.json` (`CODEX_HOME` overrides the folder), same outer shape as Claude Code's. Codex has command hooks only, so every event runs `sessionglow-cli hook --port N --agent codex`, which forwards stdin. The payload has the same `session_id`, `cwd` and `hook_event_name` fields and the same event names, so the table above applies unchanged. Installed events: `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `Stop`, `Interrupt`, `SessionEnd`. Limits: no `error` state (the only failure event also fires for retried attempts); hosted tools fire no tool hooks; Codex skips new hooks until the user trusts them with `/hooks`; which shell runs the command on Windows is undocumented (a CLI path with spaces may fail under PowerShell).

**OpenCode.** One plugin file, `~/.config/opencode/plugins/sessionglow.js`, auto-loaded. It forwards a fixed set of events as `opencode.<event type>` with session id and folder only. It is written for OpenCode's current plugin API (default export with `id` and `setup`; `ctx.tool.hook`, `ctx.session.hook`, `ctx.event.subscribe`), because the desktop app of December 2026 rejects the older format (`export const X = async => hooks`); versions that only know the older format are not supported. UNVERIFIED: the event envelope (`properties`, `data` or flat; the plugin accepts all three) and which bus events reach plugins. `session.execution.failed` is sent as `opencode.session.error`.

**GitHub Copilot CLI.** One hooks file of our own, `~/.copilot/hooks/sessionglow.json` (`COPILOT_HOME` overrides the folder); Copilot reads every `*.json` there, so no user file is edited. Its payload is camelCase (`sessionId`, `cwd`) and carries no event name, so each hook runs `sessionglow-cli hook --agent copilot --event <name>` through `exec` (no shell) and the intake reads the name from the query. Mapping: `sessionStart` start, `userPromptSubmitted`/`postToolUse`/`postToolUseFailure` thinking, `preToolUse` working, `permissionRequest` and `notification` with `permission_prompt` needs input, `agentStop` finished, `errorOccurred` error, `sessionEnd` removed, `subagentStart`/`subagentStop` subagents. Copilot denies a tool call when a `preToolUse` hook exits non-zero, so the `hook` command exits 0 even on arguments it does not know. UNVERIFIED: everything against a real Copilot CLI (tested with a simulated event only). Source: docs.github.com/en/copilot/reference/hooks-configuration.

**Gemini CLI.** Command hooks in `~/.gemini/settings.json`, same outer shape as Claude Code's, merged and removed the same way. Payload has `session_id`, `cwd`, `hook_event_name`. Mapping: `SessionStart` start, `BeforeAgent`/`AfterTool` thinking, `BeforeTool` working, `Notification` with `ToolPermission` needs input, `AfterAgent` finished, `SessionEnd` removed. No error state and no subagent events exist. Gemini waits for its hooks and parses their output as JSON, so for this agent the `hook` command prints `{}`; timeout 3000 ms. UNVERIFIED: everything against a real Gemini CLI (simulated event only), the Windows shell and path quoting, and whether hooks need enabling first. Note: the docs say Gemini CLI was replaced by Antigravity CLI for some account types in June 2026. Source: geminicli.com/docs/hooks/reference.

**Kiro CLI**. One hooks file of our own, `~/.kiro/hooks/sessionglow.json` (Kiro CLI version 3 loads every `*.json` in that folder; `SESSIONGLOW_KIRO_DIR`, a variable of ours, overrides the `.kiro` folder), so no user file is edited. Shape: `{"version":"v1","hooks":[{"name","trigger","action":{"type":"command","command"},"timeout"}]}`, timeout in seconds (5; Kiro's default is 60). The payload has Claude Code's `hook_event_name`, `session_id` and `cwd`, and the triggers carry Claude Code's names, so the table in section 5 applies unchanged. Installed triggers: `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PermissionRequest` (Kiro CLI 3.4 and later), `Stop`, `SubagentStop`, `SessionEnd`. Kiro adds a command hook's stdout to the agent's context and blocks the tool call or the prompt when a `PreToolUse` or `UserPromptSubmit` hook exits non-zero, so the `hook` command prints nothing and exits 0; a `PermissionRequest` hook without a decision leaves the normal prompt in place. Limits: no `error` state (no failed-turn trigger); a denied permission stays `needs_input` until the turn ends. UNVERIFIED: everything against a real Kiro CLI (simulated event only); the folder on Windows (the docs only say `~/.kiro/hooks/`); which shell runs the command on Windows (a CLI path with spaces may fail); whether a Kiro CLI older than 3.4 skips only the unknown `PermissionRequest` trigger or the whole file; whether subagent tool calls carry `agent_id`. Sources: kiro.dev/docs/hooks, kiro.dev/docs/hooks/types, kiro.dev/docs/hooks/actions, kiro.dev/docs/cli/v3/hooks-migration.

**Pi**. One extension file of our own, `~/.pi/agent/extensions/sessionglow.ts` (auto-discovered; `SESSIONGLOW_PI_DIR`, a variable of ours, overrides the `.pi/agent` folder). It is plain JavaScript in a `.ts` file (Pi loads extensions through jiti, uncompiled) and posts `pi.<name>` with session id (`ctx.sessionManager.getSessionId()`) and folder (`ctx.cwd`) only, without waiting for the answer. It registers notification events only, whose return values Pi ignores; `input` (which can transform or swallow the prompt), `tool_call` and the `before_` events are not registered.

| Event from the extension | State |
|---|---|
| `pi.session_start` | create `idle` if new |
| `pi.agent_start`, `pi.tool_execution_end`, `pi.ui_prompt_end` (during a run) | `thinking` |
| `pi.tool_execution_start` | `working` |
| `pi.ui_prompt_start` | `needs_input` |
| `pi.agent_settled` | `done` |
| `pi.agent_aborted` (`agent_settled` with `aborted`), `pi.idle` (`ui_prompt_end` outside a run) | `idle` |
| `pi.session_shutdown` | session removed |

Limits: `needs_input` shows only around a dialog an extension opens (`ctx.ui.select`, `confirm`, `input`, `editor`, `custom`); no `error` state (the docs name no field that tells a failed run from a finished one); `thinking` begins at `agent_start`, a moment after the prompt. UNVERIFIED: everything against a real Pi (the extension was run under Node with a stand-in `pi` object only); the folder on Windows; whether `agent_start` handlers are awaited. Source: github.com/earendil-works/pi, `packages/coding-agent/docs/extensions.md`.

**Grok Build CLI**. One hooks file of our own, `~/.grok/hooks/sessionglow.json` (Grok reads `~/.grok/hooks/*.json`; `GROK_HOME` overrides the `.grok` folder), in Claude Code's file shape with command hooks, timeout in seconds (5). The payload is camelCase (`hookEventName`, `sessionId`, `cwd`), parsed by the intake; the event names are Claude Code's, so the table in section 5 applies. Installed events: `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `Notification`, `Stop`, `StopFailure`, `SubagentStart`, `SubagentStop`, `SessionEnd`. Grok has no `PermissionRequest` event. For `PreToolUse` exit 0 allows and exit 2 denies; timeouts, crashes and malformed output fail open; for passive events stdout is ignored. So the `hook` command prints nothing and exits 0. Limits: `needs_input` depends on `Notification` carrying a type as Claude Code's does (`notification_type` or `notificationType` with `permission_prompt`); the docs do not describe that payload, so a permission prompt may not show at all. UNVERIFIED: everything against a real Grok Build CLI (simulated event only); whether the hooks folder follows `GROK_HOME`; the folder and the shell on Windows; the subagent fields. Sources: docs.grok.com/build/features/hooks, docs.grok.com/build/settings/reference.

**Cursor desktop**. Hooks merged into `~/.cursor/hooks.json` (`SESSIONGLOW_CURSOR_DIR`, a variable of ours, overrides the `.cursor` folder). Shape: `{"version":1,"hooks":{"stop":[{"type":"command","command":"...","timeout":5}]}}`: the entries are the handlers themselves, not groups; timeout in seconds; `version` is added when missing. The payload has `conversation_id` (the session; `session_id` is the same value where it appears), `hook_event_name` and `workspace_roots`, whose first entry is the folder; the intake prefixes the event with `cursor.`. On Windows the app runs hook commands through PowerShell and pipes the JSON in, so a CLI path with spaces is written as `& "path"`. For this agent the `hook` command prints `{}`: an exit 0 is read as "use the JSON output", and an empty object sets no field.

Only hooks that cannot block are installed, and the installer has no way to add another:

| Event | State | Why it is safe |
|---|---|---|
| `sessionStart` | create `idle` if new | fire-and-forget: the app does not wait for it or enforce its answer |
| `postToolUse`, `afterAgentThought` | `thinking` | output is optional added context only, or nothing |
| `stop` | `done` | output is `followup_message` only; `{}` has none |
| `sessionEnd` | session removed | fire-and-forget, response not used |

Never installed: the permission hooks (`preToolUse`, `beforeShellExecution`, `beforeMCPExecution`, `beforeReadFile`, `subagentStart`), which block the action when a hook's output is not valid JSON, and `beforeSubmitPrompt`, which can refuse the prompt and whose default for a missing answer the docs do not state. Limits that follow: no `working` state, no `needs_input`, no `error` (an aborted or failed turn shows as finished: `stop` carries a `status`, which is not one of the fields we read), and `thinking` starts at the first completed thought or tool result, not at the prompt. Sessions of cloud agents are not covered (they do not run the user's `hooks.json`). After an uninstall into a file that did not exist before, `{"version": 1}` is left behind. UNVERIFIED: everything against a real Cursor (simulated event only); the folder on Windows; that `{}` and an exit 0 are accepted silently by all five events; whether the common fields are present on every event. The Cursor documentation addresses (cursor.com/docs/agent/hooks) redirect permanently to docs.grok.com/build/agents-window/hooks, which describes the same `~/.cursor/hooks.json` under the product name "Grok Build" (Agents Window); that page is the source, and whether every detail holds for an app still named Cursor could not be confirmed. Sources: docs.grok.com/build/agents-window/hooks, docs.grok.com/build/agents-window/reference/third-party-hooks.

**Antigravity** (app, CLI and IDE read the same file). One hook set of our own, the top-level key `sessionglow`, merged into `~/.gemini/config/hooks.json` (`SESSIONGLOW_GEMINI_DIR` overrides the `.gemini` folder, as for Gemini CLI); the user's other hook sets are not touched, and a set of that name that is not ours is refused. Shape: `{"sessionglow":{"SessionStart":[h],"PreInvocation":[h],"PreToolUse":[{"matcher":"","hooks":[h]}],"PostToolUse":[{"matcher":"","hooks":[h]}],"Stop":[h]}}` with `h` = `{"type":"command","command":"...","timeout":5}`: tool events take matcher groups, the other events a plain handler list; timeout in seconds (default 30). The payload is camelCase (`conversationId`, `rootConversationId`, `hookEventName`, `cwd`). Mapping: `SessionStart` start, `PreInvocation` (before each model call) and `PostToolUse` thinking, `PreToolUse` working, `Stop` finished. A subagent is a conversation of its own whose `rootConversationId` names the top-level one: its events count for that session, with its `conversationId` as the subagent id, and its `Stop` only ends the subagent. For this agent the `hook` command prints `{}`: for `PreToolUse` that is the documented default `allow`, which "delegat[es] to remaining hooks and normal permission checks" (it does not approve anything; `auto_approve` is the value that would), for `PostToolUse` it leaves the result unchanged, for `Stop` it lets the agent stop. A failing hook (non-zero exit, timeout, invalid JSON) is logged and ignored by Antigravity. Runs through `cmd.exe` on Windows. Limits: no `needs_input` (no event fires when a prompt appears), no `error` (`Stop` carries a `terminationReason`, which is not one of the fields we read, so a failed or cancelled run shows as finished), no session end event (a conversation goes idle after `done` and is dropped by the stale timeout). UNVERIFIED: everything against a real Antigravity (simulated event only); the folder on Windows; whether hooks fire inside subagent conversations; whether `Stop` fires once per turn. Source: antigravity.google/docs/hooks.md.

**Droid (Factory)**. Command hooks under the `hooks` key of `~/.factory/settings.json` (`SESSIONGLOW_FACTORY_DIR`, a variable of ours, overrides the `.factory` folder), in Claude Code's file shape, merged and removed the same way; timeout in seconds (5; Droid's default is 60). Droid runs command hooks only (`http` and other types are ignored and reported). The payload has `session_id`, `cwd` and `hook_event_name`, and the event names are Claude Code's, so the table in section 5 applies. Installed events: `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Notification` (`notification_type` `permission_prompt` or `elicitation_dialog`: needs input; `idle_prompt` as for Claude Code), `Stop`, `SubagentStop`, `SessionEnd`. `PermissionRequest` is not installed: Droid does not know it. A Droid subagent runs as a session of its own (`SubagentStop` carries its id, plus the caller's in `calling_session_id`, which we do not read), so for this agent `SubagentStop` removes that session. Plain stdout would be added to the model's context on `UserPromptSubmit` and `SessionStart`, and exit 2 blocks, so the `hook` command prints nothing and exits 0. Runs through `cmd.exe /d /s /c` on Windows. Limits: no `error` state; a subagent shows as a second session while it runs; Droid lets an event defined in `~/.factory/hooks.json` (where its own `/hooks` screen saves) replace the same event in `settings.json`, so a user with, say, their own `Stop` hook there loses our `Stop`. We do not write to `hooks.json`, because there our entry would in turn switch off the user's hooks for that event in `settings.json`. UNVERIFIED: everything against a real Droid (simulated event only); the folder on Windows. Source: docs.factory.com/reference/hooks-reference.

**Qwen Code**. Hooks under the `hooks` key of `~/.qwen/settings.json` (`SESSIONGLOW_QWEN_DIR`, a variable of ours, overrides the `.qwen` folder), in Claude Code's file shape, merged and removed the same way. Each is a command hook in exec form (`"command": "<cli>", "args": ["hook", "--port", "N", "--agent", "qwen"]`): no shell, so no quoting question; timeout in seconds (5; a value of 1000 or more would be read as milliseconds); `"async": true` on every event but `SessionEnd`, so Qwen neither waits for the hook nor takes a decision from it. The payload has `session_id`, `cwd`, `hook_event_name`, `agent_id`, `agent_type` and `notification_type` as Claude Code's does, and the same event names, so the table in section 5 applies with every state, `error` and subagents included. Installed events: `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `PermissionRequest`, `Notification`, `Stop`, `StopFailure`, `SubagentStart`, `SubagentStop`, `SessionEnd`. Qwen also has HTTP hooks, which could post to the daemon directly; they are not used, because they cannot be async (Qwen waits, by default up to 600 s), a URL allowlist in the user's settings can refuse them, and after three failed calls in a row (sessionglow not running) Qwen mutes the hook for the rest of the session. UNVERIFIED: everything against a real Qwen Code (simulated event only); the folder on Windows; whether `async` hooks are allowed on every event. Source: qwenlm.github.io/qwen-code-docs/en/users/features/hooks.

**One session reported twice**. Grok Build CLI also runs the hooks in Claude Code's settings and in `.cursor/hooks.json` (on by default; off with `[compat.claude] hooks = false` and `[compat.cursor] hooks = false` in `~/.grok/config.toml`, or `GROK_CLAUDE_HOOKS_ENABLED` and `GROK_CURSOR_HOOKS_ENABLED`), and the Cursor desktop app runs the command hooks in Claude Code's settings (setting "Include Third-Party Plugins, Skills, and Other Configs", on by default). With the Claude Code connector installed next to theirs, one session can therefore send its events twice. Sessions are keyed by session id alone, so both streams land in one session as long as the tool gives both the same id; both map to the same states. The label is the first agent name an event carries: an unnamed (Claude Code) session takes the name once a named event arrives, and a name never changes afterwards, so the label cannot flip. Known limit: if the tool hands Claude-format hooks a different session id, or a payload we cannot tell apart from Claude Code's under another id, the session shows twice, once as Claude Code; the permitted fields cannot decide that. The docs do not say which id or payload those hooks get. A payload in the tool's own field names sent to the Claude Code endpoint is rejected (400) and changes nothing. One rough edge: Claude Code's `SessionStart` hook of ours is in exec form (`command` plus `args`); a tool that runs the command without the `args` gets the CLI's usage text and exit code 2. Cursor maps it to `sessionStart`, which it documents as unable to block.

**Researched, not built.** Amp, Cline: in-process plugins only. Aider: a "finished" notification command only. Zed: no hooks.

| Event from the plugin | State |
|---|---|
| `opencode.session.created` | create `idle` if new |
| `opencode.session.status.busy`, `.retry`, `opencode.tool.execute.after`, `opencode.permission.replied` | `thinking` |
| `opencode.tool.execute.before` | `working` |
| `opencode.permission.asked` | `needs_input` |
| `opencode.session.idle`, `opencode.session.status.idle` | `done` |
| `opencode.session.error` | `error` |
| `opencode.session.deleted` | session removed |

Closing OpenCode sends no event; the session goes idle after `done` decays and is dropped by the stale timeout.

### 5b. Claude usage

Opt-in (Connectors, Claude Code, Settings; or `sessionglow-cli usage on | off`). Hooks do not carry these figures; a Claude Code mod can read them. The option writes our mod (`claude-mod.js`) as a plugin folder to `skills/sessionglow` beside the user's `settings.json`, which Claude Code loads in every new session, in the terminal (2.1.287 or later) and in the desktop app. A folder of that name that is not ours is left alone. Switching off, or removing the Claude connector, deletes the folder.

The mod listens to `session.start` and `session.measure` (raised when a figure moved, so nothing is polled) and posts `session_id`, the context percentage and the percentage and reset time of the 5-hour and 7-day limits (`usage::Report`) to `POST /usage` on the loopback port (same `Host` and `Origin` rules as `/hook`). It ignores every error, so a session goes on when sessionglow is not running. The daemon keeps the last limits (percentages, reset times and when they came; also in `usage.json` beside the config, so a restart does not empty the gauge) and one context figure per known session (memory only). Switching off deletes the file. With the option on and no figures yet, Sessions says how to get them: a session that was open before needs `/reload-plugins` once. `/status` gains `usage` and, per session, `context`; a limit whose reset time has passed is left out.

Tried in a real desktop session on 2026-12-22 (Claude Code 2.1.354). The limits need a Claude subscription. The figures do not drive the lamps. After a change of the port the option has to be switched off and on. Not used, on purpose: the account's login token (Anthropic forbids it to other apps) and the transcript.

## 6. States, colours, aggregation

| State | Default colour | Default effect |
|---|---|---|
| `needs_input` | red | slow pulse, optional |
| `plan_ready` | cyan | slow pulse |
| `rate_limited` | yellow | steady |
| `error` | orange | steady |
| `working` | blue | steady |
| `compacting` | purple | slow pulse |
| `done` | green | steady, then fade back |
| `idle` / no sessions | restore previous lamp state | |

All colours, brightness and effects are configurable in the app (see "State editor" in section 8), not only in the config file.

Per-state settings:

| Setting | Values |
|---|---|
| `enabled` | on/off; a disabled state leaves the lamps untouched |
| `color` | any colour via picker, or "keep lamp colour": the one the lamp had before the takeover |
| `brightness` | 1 to 100 %, limited by the global cap |
| `effect` | `steady`, `pulse` (soft breathing), `blink` (hard on/off), `flash_once` (attention flash, then steady) |
| `speed` | effect period, slow / medium / fast |
| `transition_ms` | fade time into this state |
| `hold_seconds` | `done` only: how long green stays before restoring |

Effects are timed by the daemon, so they work on every colour lamp; blink speed is bounded by the bridge rate limit.

### Optional split: `thinking` and `working`

The state editor offers `thinking` (prompt submitted, no tool running) separately from `working` (tool running: between `PreToolUse` and `PostToolUse`). Both default to blue, so the split is invisible until the user gives them different colours. Apply a minimum dwell time (default 2 s) before switching between the two, otherwise short tool calls make the lamps flicker.

### Escalation while waiting

Off by default (`[escalation]`). While an output shows `needs_input` or `plan_ready`, its signal gets stronger in up to two steps. The wait is counted from the session in that output's scope that has needed input longest, so a per-project lamp escalates on its own project's wait, and the wait starts over when that session is answered, also when another session keeps the state at `needs_input`.

| Step | When | Lamps | Sound |
|---|---|---|---|
| 0 | from the start | the state's own look | the state's sound, once |
| 1 | after `after_minutes` (default 2) | same effect one speed faster, brightness 100 %; `steady` and `flash_once` become a medium pulse | again, if `repeat_sound` |
| 2 | after a further `then_after_minutes` (default 10; 0 = no second step) | fast blink, brightness 100 % | again, if `repeat_sound` |

The steps themselves are fixed; only the delays and the sound repeat are settings. The brightness limit applies as for any look. While paused or in quiet hours nothing is shown or played; afterwards the output resumes at the step the wait has reached. A preview shows the plain look. The desktop notification is not repeated. The timing is `config::Escalation::level`, the look `StateSettings::escalated`; an output is told through `Sink::escalate` only when its step changes. Every lamp system follows the steps; tested against mocks for WLED, LIFX, Govee and Nanoleaf, not yet with real devices.

### Glow on a change

Off by default (`hue.glow_on_change`; Lamps, "For all lamps"). The Room's burst on the real lamps: when a session changes its state, the lamps that follow it dim to a quarter (0.5 s), swell to the brightness limit (1 s) and fade back to what they showed (1.8 s), in the colour of the session's **new** state, whatever effect the shown state has. So a session that finishes glows green although another one keeps the lamps blue.

Tool calls glow too, as in the Room (the switches between `thinking` and `working`). They come quickly, so they never cut a running glow short: one that arrives during a glow is skipped. Any other change starts its own glow at once. No glow for: `idle`, a disabled state, a preview, while paused or in quiet hours, and, while the lamps wait for the user, any change that does not wait for the user too. The rule is `Daemon::glow`, the look `sink::Glow`; outputs are told through `Sink::glow`. A lamp that shows a state in its own colour (`keep`) swells in brightness only.

The steps are shared by all lamp drivers (`sink::Glow`). WLED, LIFX and Nanoleaf fade by themselves; Nanoleaf only in whole seconds, so its glow takes 4 s. Govee's LAN API cannot fade: its lamps jump between the three steps. An effect the device runs itself (WLED, LIFX, Nanoleaf) is started again afterwards. Tested against mocks for these four, not yet with real devices.

### Finished stays lit until seen

Off by default (`session.done_until_seen`). With it on, `done` no longer fades after `hold_seconds` by the clock alone. A session's `done` ends when the first of these happens:

| What happens | Why it counts as seen |
|---|---|
| Any next event of that session (a new prompt) | the user is working in it again; this needs no setting |
| The settings window gets the focus (opened, clicked, or raised by a tray click) | the user is looking at sessionglow itself; ends every `done` at once |
| The user has been at the PC for `hold_seconds` while it was lit | the lamp was up in front of them for the normal hold time |
| `done_limit_minutes` have passed (default 60) | upper limit, so a lamp does not stay green all night |

"At the PC" means keyboard or mouse input within the last 60 seconds, from the system's time since the last input (Windows `GetLastInputInfo`). Only that duration is read, never what was typed or clicked. If the user is at the PC when the session finishes, this is the same as before: green for `hold_seconds`, then restore. If they are away, green stays, and the hold time starts when they come back. In quiet hours and while paused nobody can see the lamps, so `done` fades after `hold_seconds` as usual and nothing is waiting when the lamps come back. A `done` that is still waiting is not dropped as silent. On systems without an idle time (not Windows) the user counts as always present, so the setting changes nothing there except that focusing the window clears `done`.

Considered and not used alone: only the next event of the session (a finished session the user reads but does not continue would stay green until the limit); only the window or tray (the user would have to click to clear a lamp they have plainly seen); input alone without the hold time (the lamp would go dark the moment the user touches the mouse, before they look up).

### Aggregation across sessions

Default mode `priority`: the lamp shows the highest-priority state among all sessions: `needs_input` > `plan_ready` > `rate_limited` > `error` > `working` > `thinking` > `compacting` > `done` > `idle`.

Optional mode `per-project`: map a project directory (`cwd` prefix) to specific lamps, so each lamp follows one project. As built: a lamp belongs to at most one project; a session counts for a project when its `cwd` is the folder or below it (separators and case ignored); selected lamps without a project keep following all sessions; the tray always shows all sessions. `lights` holds lamp ids of any system: each system takes its own out of the list (`Config::lamp_groups`) and runs one sink per group.

Quiet hours: a daily window in local time (may cross midnight) in which every output stays idle and lamps are restored. Sessions are still tracked. A preview from the settings window still shows.

## 7. Hue integration

- API: CLIP v2 over HTTPS on the local bridge, header `hue-application-key`.
- Discovery order: mDNS (`_hue._tcp`), then `discovery.meethue.com`, then manual IP entry.
- Pairing: user presses the link button; tool calls `POST https://<bridge>/api` with `devicetype`. Show a countdown in the UI.
- TLS: the bridge uses a certificate not trusted by the OS. Pin the certificate on first pairing; do not disable verification globally. Implemented as trust on first use: the exact certificate the bridge presents during pairing (when the user presses the link button) is saved as `bridge.der` next to the config, and afterwards only that certificate is accepted; the handshake signature is always verified. This works for every bridge generation and does not depend on the Signify CA details that could not be verified. A replaced or factory-reset bridge needs pairing again. TLS stack: `rustls` with the `ring` provider (no CMake/NASM needed on Windows).
- Key storage: OS credential store (Windows Credential Manager, macOS Keychain, libsecret). Fallback: config file with user-only permissions. Never log the key.
- Listing: `GET /clip/v2/resource/light`, `/room`, `/zone`, `/device`. Show lamps grouped by room, with a "blink to identify" button. Identify is on the *device* resource: `PUT /clip/v2/resource/device/<id>` with `{"identify":{"action":"identify"}}` (**VERIFIED**, OpenHue spec).
- Control: `PUT /clip/v2/resource/light/<id>` with `on`, `dimming`, `color.xy`, and `dynamics.duration` for soft transitions.
- Rate limits: keep to roughly 10 light commands per second and 1 group command per second (**UNVERIFIED**: the official pages need a developer login; the figures match common community guidance.). Queue and coalesce; only the latest target state per lamp matters.
- Pairing response (**VERIFIED**, OpenHue spec): body `{"devicetype":"sessionglow#<host>","generateclientkey":true}`; success returns `username` (the application key) and `clientkey`; before the button is pressed the bridge returns error type 101, "link button not pressed".
- The light resource also has native `signaling` (`on_off`, `on_off_color`, `alternating`, with duration) and `alert` (`breathe`). Not used; a cheaper alternative to daemon-timed `blink` and `flash_once`.

### Lamp behaviour rules

- Snapshot each selected lamp (on/off, brightness, colour or colour temperature) before the first takeover; restore it when the tool returns to idle, is paused, or exits.
- If the user changes a lamp manually during takeover (seen via the bridge event stream, `GET /eventstream/clip/v2`), update the snapshot rather than fighting the change. Not built.
- Option `leave_off_lamps_off` (default true): never switch on a lamp that was off.
- Brightness cap (default 60 %).
- White-only lamps: selectable. They get the state's brightness and effect without a colour, and their white tone is left alone, so a steady state looks like plain light; pulse and blink are what make them useful. On/off-only devices (no dimming) are skipped. Checked on a real white lamp.
- Quiet hours and a global pause toggle in the tray menu.
- Restore journal: each lamp taken over gets a file in `restore/` under the config folder holding its restore command; a normal restore deletes it, and the next start replays files younger than 12 hours. This recovers lamps after a crash or shutdown. An entry also stays when a lamp could not be reached for its restore; the next takeover then uses the entry as the original, not the state colour the lamp still shows. It assumes one sessionglow process per config folder.

### 7a. WLED

Written from the WLED documentation (`kno.wled.ge`, JSON API and effect list) and tested against a mock only: not yet tried with a real device.

- Config: `[wled] devices = ["192.168.1.50", "wled-desk.local"]`. Added on the Lamps screen by address, or found by mDNS (`_wled._tcp`). Adding reads `/json/info` (name, LED count, `leds.lc` bit 0 for colour). `paused` lists added devices that do not follow the sessions (the tick under All lamps).
- A whole device is one lamp: every segment gets the same look. Per-segment states are a skipped option.
- State change: one `POST /json/state` with `on`, `bri` (percent of 255, after the brightness cap), `tt` (fade in units of 100 ms, this call only), `udpn.nn` (synced devices do not follow) and per segment `fx`, `sx`, `ix`, `pal` 0 and `col` (state colour, black as secondary).
- Effects run on the device: steady is Solid (0), pulse is Breathe (2, `sx` 48, 128 or 255), blink is Blink (1, `sx` 155, 195 or 215, `ix` 128). The speeds give about the periods of the Hue effects, computed from the firmware formulas, not measured. Flash once has no WLED effect and is three timed brightness calls.
- Snapshot: the whole `GET /json/state` before the first change; restore sends it back whole. A preset comes back through `ps`; a playlist (stopped by our effect change, `pl` is read-only) through `ps` set to its id. The journal is `restore-wled/` in the config folder, same rules as for Hue.
- The brightness cap and `leave_off_lamps_off` under `[hue]` hold for WLED too; quiet hours and pause come from the daemon. White-only strips get brightness and effect without colour.
- Skipped: segments as separate lamps, an identify button, console commands (`sessionglow-cli serve` does not drive WLED), IPv6 addresses.

### 7b. IKEA lamps through the Dirigera hub

Code: `crates/core/src/dirigera/`, UI: `app/ui/src/lib/lamps/Ikea.svelte`. **Not yet tried with a real hub**: everything below was read from the source of the community libraries `lpgera/dirigera` and `Leggin/dirigera` on 2026-12-22 and is tested against a mock hub written from them. IKEA publishes no documentation for this interface and may change it.

- API: HTTPS on the hub, `https://<ip>:8443/v1`, header `Authorization: Bearer <token>`.
- Discovery: mDNS `_ihsp._tcp`, then manual IP entry. No cloud lookup.
- Pairing (PKCE): `GET /oauth/authorize?audience=homesmart.local&response_type=code&code_challenge=<c>&code_challenge_method=S256` returns `code`; the user presses the action button on the bottom of the hub; `POST /oauth/token` (form: `code`, `name`, `grant_type=authorization_code`, `code_verifier`) returns `access_token`. The window is 60 s; the app asks once a second. What the hub answers before the press is **unverified**: any refusal counts as "not pressed yet".
- TLS: the same rule as Hue. The certificate the hub presents during pairing is saved as `dirigera.der` next to the config; afterwards only that certificate is accepted, and the handshake signature is always verified. There is no path that skips verification. IKEA's root certificate (which `lpgera/dirigera` trusts, with the host name check off) is not used: it would accept any hub. **Unverified**: whether the hub keeps its certificate across firmware updates. If it does not, the app reports a changed certificate and the hub must be connected again.
- Token storage: OS credential store (service `sessionglow`, account `dirigera`), config file as fallback. Never logged.
- Listing: `GET /devices`, devices with `type` `light`. `capabilities.canReceive` tells the kind: `lightLevel` (dimmable), `colorTemperature` (white spectrum), `colorHue` and `colorSaturation` (colour).
- Control: `PATCH /devices/<id>` with `[{"attributes": {...}, "transitionTime": <ms>}]`. The hub takes one attribute group per request (`isOn`; `lightLevel`; `colorTemperature`; `colorHue` with `colorSaturation`) and sets colour and level only while the lamp is on. So a change is up to three requests, in the order on, colour, level; attributes that already have the wanted value are not sent again, which leaves one request per step of an effect. Requests are at least 150 ms apart (no limit is documented; hubs are reported to become unstable under heavy traffic). A network error gets one more try, because the hub closes idle connections after about 5 s.
- Lamp logic: the Hue driver (`hue::sink::Driver`) unchanged, with the hub client as its `Bridge`. The client translates xy to hue and saturation, mirek to kelvin. The lamp behaviour rules of section 7 hold as they are, with the brightness limit and `leave_off_lamps_off` taken from `[hue]`; quiet hours and pause are the daemon's.
- Restore: the client keeps the attributes it read at the snapshot and sends those numbers back, so the restore is exact. After a crash the restore journal (`restore-dirigera`) holds the converted values only: brightness and on/off come back exactly, a colour within a degree or two of hue.
- Not built: blink to identify, the console commands. `sessionglow-cli serve` does not drive IKEA lamps.
- Routes not taken: Matter (the hub is a Matter bridge, but the app would have to be a full Matter controller) and the old Tradfri gateway (CoAP, no longer developed by IKEA).

### 7c. LIFX bulbs

**Not yet tried with a real device.** Built from the LAN protocol documentation (lan.developer.lifx.com) and tested against a mock bulb (`lifx::mock`, a loopback UDP socket). Code: `crates/core/src/lifx`.

- Transport: LIFX LAN protocol, UDP port 56700, standard library socket, no new dependency. No cloud API, no account, no key to store.
- Finding bulbs: broadcast `GetService` (tagged, target zero) to `255.255.255.255`, asked twice, answers collected for 1.5 s; or one bulb by IP address where broadcasts do not pass. Each bulb is then asked for its label (`GetColor`) and product (`GetVersion`); white-only products are a list taken from the official product registry, anything unknown counts as colour. Devices that do not answer `GetColor` (switches) are left out.
- Config: `[lifx]` with `bulbs`, a list of `serial`, `address` (`ip:port` as announced), `label`, `color`, `selected`. Missing in old files, which load unchanged. The brightness limit and `leave_off_lamps_off` are the ones under `[hue]`: one set of lamp rules for all lamps.
- Reliability: every change asks for an acknowledgement (`ack_required`) and is sent up to three times, 400 ms apart. A bulb that stays silent is skipped; the others still follow.
- Look: `SetColor` with the state's hue and saturation, its brightness under the limit, kelvin 3500 and the state's fade. White-only bulbs and the colour `keep` get the bulb's own hue, saturation and kelvin with the new brightness. A bulb that was off (and may be used) also gets `SetLightPower` 65535.
- Effects run inside the bulb, started by one `SetWaveform` after a `SetColor` to the state's colour without fade; nothing is timed by the daemon. `transient` is set, so a waveform ends on the state's colour.
  - pulse: `SINE` towards 30 % of the brightness; period 4 s, 2.5 s or 1.5 s (slow, medium, fast); 1 000 000 cycles.
  - blink: `PULSE` towards brightness 0, skew 0 (half dark, half lit); period 2 s, 1.2 s or 0.8 s; 1 000 000 cycles.
  - flash once: `PULSE` towards 30 %, period 500 ms, one cycle.
- Snapshot and restore: power and HSBK are read before the first change and written to `restore-lifx/<serial>.json`; restore sends `SetColor` (400 ms fade, which also ends a waveform) and `SetLightPower` with the old values, a bulb that was off goes dark first. The file goes when the bulb confirmed; after a crash the next start restores from it (entries older than 12 hours are dropped).
- Limits: a bulb that got a new address is found again by a new search; multi-zone strips and tiles are driven as one light; no "identify" button; the console tool drives the selected bulbs in `serve` but has no commands to search or select.
- To check on real hardware: that a `SetColor` ends a running waveform, that 1 000 000 cycles is accepted as "until told otherwise", the blink's dark phase, and what Windows Firewall shows on the first search.

### 7d. Govee lamps

**Not yet tried with a real device.** Written from Govee's official LAN guide (`app-h5.govee.com/user-manual/wlan-guide`, read 2026-12-22) and tested against a mock device on loopback UDP (`crates/core/src/govee/mock.rs`, fixtures in `tests/fixtures/govee`).

- API (**VERIFIED** against the guide): JSON `{"msg":{"cmd":..,"data":..}}` in UDP packets. Scan: `{"cmd":"scan","data":{"account_topic":"reserve"}}` to multicast `239.255.255.250:4001`; devices answer to port 4002 on the sender with `ip`, `device` (id), `sku` and version fields. Control on the device's port 4003: `turn` (`value` 0 or 1), `brightness` (`value` 1 to 100), `colorwc` (`color` r/g/b 0 to 255 and `colorTemInKelvin` 2000 to 9000, or 0 to use the colour), `devStatus` (answered with `onOff`, `brightness`, `color`, `colorTemInKelvin`).
- The guide knows no transitions, effects, scenes or segments, and no acknowledgements; only `scan` and `devStatus` are answered. That the `devStatus` answer also goes to port 4002 is not stated in the guide (**UNVERIFIED**, common knowledge from other clients).
- Setup is the user's: add the lamp in the Govee Home app and switch on "LAN Control" in its settings. A lamp without it never answers. The guide lists the supported models; the switch may appear only after a restart of the lamp and up to 30 minutes.
- One UDP socket on port 4002 for the whole process (`govee::Lan`), opened only when a Govee lamp was added or the user searches, so nobody else gets the Windows firewall prompt. The scan also goes to `255.255.255.255:4001`; a lamp can be added by its IP address (unicast scan plus `devStatus`). A device's address is the sender address of its answer, never the `ip` field.
- Driver: `govee::sink::Driver`, its own and not the Hue one (xy, mirek and fade times do not map to an exact restore here). Snapshot by `devStatus` before the first change; a device that does not answer is not taken over. Restore sends the snapshot's `colorwc` (both values as read), `brightness` and `turn` (off last). Restore journal in `restore-govee/`, like Hue's.
- No acknowledgements: after the first frame of a look and after a restore, the state is read back and the commands are sent again (up to three times) if it does not match. Effect steps are not read back.
- Effects are timed single commands, never faster than 400 ms: pulse alternates `brightness` between the level and 30 % of it (2 s, 1.25 s, 0.75 s per half), blink alternates `turn` (1 s, 0.6 s, 0.4 s), flash once dips the brightness once. There is no fade, so `transition_ms` is ignored and effects are coarser than on Hue (**UNVERIFIED** on hardware: how fast a real device follows, and whether `turn` fades on some models).
- Limits: a running scene, DIY effect or per-segment colours are not part of `devStatus` and do not come back after a restore. No "identify" button. On a PC with several network interfaces the scan uses the one Windows prefers.
- Config: `[govee]` with `devices` (`id`, `ip`, `sku`) and `paused` (ids of added devices that do not follow); the section is optional. The brightness limit and `leave_off_lamps_off` are the ones under `[hue]`; the limit of its own that older files hold is ignored.

### 7e. Nanoleaf

Code: `crates/core/src/nanoleaf/`, UI: `app/ui/src/lib/lamps/Nanoleaf.svelte`. **Written from the documentation and tested against a mock device only (`nanoleaf::mock`); not yet tried with a real device.** Source: the Nanoleaf Open API documentation at `nanoleaf.atlassian.net/wiki/spaces/nlapid` (the old `forum.nanoleaf.me/docs` redirects away), read 2026-12-22.

- Products: the panel products with a controller: Light Panels (NL22), Canvas (NL29), Shapes (NL42), Elements (NL52, white only) and Lines (NL59). The documentation's mDNS table also lists NL64 and NL69 without naming them. The Wi-Fi Essentials (NL71 to NL75: string lights, lightstrips, rope lights, floor lamp, Wi-Fi A19 bulb, firmware above 3.0.10) have their own page with a "very similar" API; they are handled by model prefix (hex palette, see below) but that page is less complete, so they are the least certain. Essentials that use Thread or Bluetooth have no such API: the UI points those users to Home Assistant.
- API: plain HTTP, `http://<ip>:16021/api/v1/<token>/...`. The token is in the URL, so URLs are never logged or put into error messages, and requests never go through a proxy (`HTTP_PROXY`). Home Assistant is asked without a proxy too when its address is local.
- Discovery: mDNS `_nanoleafapi._tcp` (TXT `md` is the model), else manual IP entry. SSDP is not used.
- Pairing: the user holds the power button for 5 to 7 seconds; the device then accepts `POST /api/v1/new` for 30 seconds and answers `{"auth_token": ...}` (403 before that). The app tries once a second for 30 seconds. Skylight and the Wi-Fi Essentials have no such button: the window is opened in the Nanoleaf app (device settings, "Connect to API"). Token storage as for Hue: credential store entry `nanoleaf:<serial number>`, config file as fallback. "Forget" also deletes the token on the device (`DELETE /api/v1/<token>`).
- A whole device is one lamp. Per-panel colours are skipped (they need the layout and the `custom` effect type).
- State: `PUT .../state` with `on`, `brightness` (`duration` in whole seconds, so fades under half a second are left to the device), `hue` and `sat`, in one body. The documentation shows each field alone and does not say that they may be combined (**UNVERIFIED**).
- Effects: pulse and blink in a colour are one call, `PUT .../effects` with `write` / `display` (a temporary effect, not saved): the built-in Fade motion (plugin `b3fd723a-aae8-4c99-bf2b-087159e0ef53`) between the state colour at palette brightness 100 and the same colour at 30 (pulse) or 0 (blink: `transTime` 1, the rest of the half period as `delayTime`; times in tenths of a second). The panels then animate by themselves and the app sends nothing until the state changes. The documentation recommends this itself for flashing a colour. The brightness cap is the device's universal brightness, which scales the palette. `flash_once`, and pulse and blink without a colour (`keep`, or Elements), use timed brightness calls like the Hue driver.
- Snapshot and restore: before the first change the app reads on/off, brightness, colour mode and the selected scene. Restore selects the scene again (`{"select": name}`), or sets hue and saturation, or the colour temperature; then brightness; power last, because selecting a scene switches the device on. An unsaved look (`*Dynamic*`, `*Static*`) has no name to select and comes back as the plain colour the device reports. The snapshot is also kept in `restore-nanoleaf/` next to the config, so a crashed run is put right at the next start.
- `hue.max_brightness` and `hue.leave_off_lamps_off` apply to Nanoleaf too; quiet hours and pause work through the daemon as for every sink.
- No rate limit is documented; the device-side effects keep the call count low anyway.

```toml
[[nanoleaf.devices]]
id = "S20221A0042"              # serial number
name = "Shapes 1A2B"
model = "NL42"
address = "192.168.1.30:16021"
enabled = true
```

## 8. User interface

Mockups of all three screens and the architecture diagram are in `docs/design/` (see its README). They are the reference for the look; the app has grown beyond them.

- Tray icon coloured by the current aggregate state. Menu: open settings, pause, quit.
- Settings window (Tauri webview), opened from the tray menu; closing it keeps the app running in the tray:
  1. Lamps (tabs). "All lamps" opens first: one list of the lamps of every connected system, each with a tick (follows the sessions), its details or why it is unreachable, its system, and an identify button where the system can (Hue, Nanoleaf). Below it the rules for all lamps: maximum brightness, switched-off lamps, quiet hours.
  2. One tab per connected system, for its setup only (search, add by address, remove or disconnect; explanations behind "How it works"), and "+ Add lamps" with the systems not connected yet. Projects with lamps of their own are a card under the lamp list, for the ticked lamps of all systems; a lamp given to a project says so in the list. The shared lamp data is in `app/ui/src/lib/lamps/store.svelte.ts`. Browser preview: `?none` starts with nothing connected.
  3. State editor: one row per state (`working`, `needs_input`, `done`, `error`) showing its colour swatch and effect. Selecting a row opens colour picker, brightness, effect, speed and timing. A "Preview on lamps" button plays the state on the selected lamps for a few seconds; "Reset to default" per state. Changes apply live and are saved to the config file.
  4. Hook status: installed or not, install/uninstall button, last event received.
  5. Live session list (project folder name and state only).
  6. Sessions: the first screen. Sessions sorted most urgent first, each with a timeline of the last 15 minutes and its running subagents; counts per state on top. A project with several sessions (section 5, Projects and grouping) is one entry showing its most urgent state, with its sessions beneath it, each named by its worktree or "Project folder"; the entry folds with mouse or keyboard and starts open. A project with one session looks as before. Each state can play a sound (none, ping, chime, alert, marimba, glow; States screen) when the outputs switch to it, also when the state is off for the lamps. The sounds are synthesised in `core::sound`, so no audio files ship; playback is Windows only for now and follows the aggregate state, pause and quiet hours like the lamps. An opt-in desktop notification (Connectors, Background) fires when the aggregate state becomes needs input. It also carries the aggregate state and the pause button. "Connectors" is a screen of its own (one per coding agent, and background options).
  7. Room: the showpiece next to Sessions, same data. Every open session is a lamp hanging in a dark room drawn in perspective, in the colour of its state: it breathes when thinking, pulses when working, flares and sends rings across the floor when it needs input, flickers on an error, holds still when finished and is an unlit bulb when idle. Sessions of one project (section 5, Projects and grouping) hang together over one spot with one label, and selecting it lists them. Subagents circle their session's bulb; the room takes the colour the real lamps show. Each lamp has its project name, state and time in text on the floor; selecting one shows the agent and the subagents. Lamps can be placed by hand: dragging a bulb or a project's name moves the lamp sideways and to the front or back (nearer is larger; what was grabbed stays under the pointer), Shift while dragging a bulb sets its height, and on the name the arrow keys do the same. A lamp dropped on another combines the two projects: they hang together over one spot with one label, in the Room only, until "Separate" in the details; "Combine with" there does the same without dragging. From the first move on every project keeps its place; new ones take the free place farthest from the others; "Reset positions" undoes it. Places are kept in the window's local storage under the opaque group id (`places.svelte.ts`), without names or paths. Plain CSS, no canvas; animations stop while the window is hidden and reduced motion gives a still picture. Sample data for the browser preview: `?sessions=12`, `?sessions=0`, `?live`.
- CLI: `sessionglow-cli hooks install | hooks uninstall [--all] | usage on|off | status | test <state> | hook`. It talks to the running app over the local port. `serve` runs the daemon in a console and `hue discover | pair [ip] | lights | select <lamp>... | identify <lamp>` covers bridge setup and lamp choice.

`test <state>` drives the lamps without Claude Code, for setup and demos.

## 9. Outputs

A `Sink` trait with `apply(state)` and `restore()`; every lamp system, the tray icon and the PC's screen implement it, and each is enabled on its own.

### On the PC's screen

Off by default (`[screen]`; Lamps, All lamps, "On this PC's screen"). For people without lamps, or beside them. The user picks one of three looks: `edge` (all four edges glow), `bar` (a thin bar along the top) or `lamp` (a small lamp with the state's name in the corner). `edge` and `bar` show the state's name for five seconds whenever it changes, so the state is never shown by colour alone.

- Colours, effects, speed, escalation, pause and quiet hours are those of the lamps; a state switched off for the lamps is not shown here either. Thinking, working and compacting are left out unless `while_working` is on (`config::Screen::look`). Brightness does not apply.
- One transparent, click-through window (`app/src-tauri/src/screen.rs`, `Glow.svelte`, the same page with `#glow`) over the chosen screen's work area (`monitor`, the system's name of it; empty or unplugged: the main screen), one pixel short so that Windows does not take it for a full-screen app. It never takes the focus, is not in the taskbar or Alt+Tab, is hidden when there is nothing to show, and does not exist while the option is off. Its only permission is to listen to events.
- `flash_taskbar`: the taskbar button flashes while a session waits for the user. When the settings window is closed to the tray it comes up minimised for that, without taking the focus (`SW_SHOWMINNOACTIVE`; Tauri's `minimize` does take it), and goes back to the tray once the session is answered, unless the user opened it.
- Limits: one screen at a time; raising the window for the flash is Windows only. Browser preview: `?style=bar&state=done#glow`.

## 10. Configuration

One TOML file in the user config directory (`%APPDATA%\sessionglow\config.toml` on Windows).

```toml
[server]
port = 17360

[hue]
bridge_id = "..."
bridge_host = "192.168.x.x"
lights = ["<light-uuid>", "<light-uuid>"]
max_brightness = 60
leave_off_lamps_off = true
glow_on_change = false

[states.needs_input]
color = "#FF2D2D"
effect = "pulse"

[states.working]
color = "#2D6BFF"

[states.done]
color = "#2DFF6B"
hold_seconds = 30
sound = "chime"                 # none (default), ping, chime, alert, marimba, glow or own
sound_file = "ding.mp3"        # for "own": the name of the chosen file

[aggregation]
mode = "priority"   # or "per-project"

[[aggregation.projects]]        # per-project mode only
path = "C:\\Development\\my-project"
lights = ["<light-uuid>"]

[quiet_hours]
enabled = false
start = "22:00"
end = "07:00"

[escalation]                    # needs input gets stronger the longer it waits
enabled = false
after_minutes = 2               # step 1: one speed faster, full brightness
then_after_minutes = 10         # step 2: fast blink; 0 = no second step
repeat_sound = true             # the needs-input sound again at each step

[session]
done_until_seen = false         # finished stays lit until you are back at the PC
done_limit_minutes = 60         # but never longer than this

[sinks]
hue = true
tray = true
notify = false                  # desktop notification when a session needs input

[screen]                        # the state on the PC's own screen
style = "off"                   # off, edge, bar or lamp
monitor = ""                    # system name of the screen, empty: the main one
while_working = false           # also thinking, working and compacting
flash_taskbar = false           # flash the taskbar button while a session waits
```

## 11. Security and privacy

- Listen on loopback only. Reject requests with a non-loopback `Host` or with an `Origin` header (blocks browser-based cross-site calls).
- Optional shared token in a hook header (`headers` plus `allowedEnvVars`).
- Besides the payload fields of section 5, the daemon looks at one thing on disk: the `.git` entry above a session's `cwd`, to tell which repository it belongs to. Nothing from it is logged or persisted.
- For "Finished stays lit until seen" the daemon asks the system how long ago the last keyboard or mouse input was. It reads that duration only, keeps it in memory, and never logs it.
- No payload content is persisted. Logs contain event name, session id prefix and state only.
- No network access except the bridge and, during discovery only, `discovery.meethue.com`.
- Updates: when the user clicks "Check for updates", one request to `api.github.com` for the latest release (`crates/core/src/update.rs`). Never on its own, nothing about the user is sent, nothing is downloaded or installed. The button to the download page opens a fixed address in the browser.
- Home Assistant: also the one address the user entered for their own Home Assistant, over its REST API with a long-lived access token kept in the credential store. No discovery, no redirects, no vendor cloud. Lights are driven with `light.turn_on` / `light.turn_off` through the Hue lamp driver (`crates/core/src/homeassistant`). Tested against a mock written from the documentation; not yet tried with a real device.
- WLED: plain HTTP to the devices the user added, on the local network only, and `_wled._tcp` mDNS during discovery. No cloud, no account, no key.
- IKEA lamps (section 7b): the Dirigera hub on the user's own network, port 8443, and nothing else. No IKEA cloud, no account.
- LIFX bulbs (section 7c) are reached on the local network only: UDP to port 56700, one broadcast when the user searches. No LIFX cloud, no account.
- Govee lamps (section 7d): UDP on the local network only, to the devices the user added and the scan addresses `239.255.255.250:4001` and `255.255.255.255:4001`. The app listens on UDP port 4002 for their answers while Govee lamps are in use; it accepts only `scan` and `devStatus` replies and only from private addresses. No Govee cloud, account or key.
- Nanoleaf (section 7e): the paired devices on the local network only, plain HTTP on port 16021; no Nanoleaf cloud or account.

## 12. Repository layout

Cargo workspace.

```
/crates/core            library: no Tauri dependency
    src/intake          HTTP hook endpoint, payload parsing
    src/session         registry, state machine, timeouts
    src/aggregate       priority and per-project modes
    src/sink            Sink trait, console sink
    src/hue             discovery, pairing, CLIP v2 client, lamp sink (snapshot/restore, effects)
    src/hooks           install/uninstall into settings.json
    src/config          TOML load/save, credential store
/crates/cli             sessionglow-cli console binary
/app/src-tauri          Tauri app: tray, window, commands, autostart
/app/ui                 settings UI (TypeScript, Vite)
/docs                   README assets, event mapping table
/tests/fixtures         recorded hook payloads, mock bridge responses
SPEC.md, README.md, LICENSE (MIT), AGENTS.md
```

## 13. Disclaimer for the README

Independent open-source project. Not affiliated with or endorsed by Anthropic or Signify (Philips Hue).

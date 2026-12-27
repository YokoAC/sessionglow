export type StateName = 'thinking' | 'working' | 'compacting' | 'needs_input' | 'plan_ready' | 'done' | 'error' | 'rate_limited'
export type Effect = 'steady' | 'pulse' | 'blink' | 'flash_once'
export type Speed = 'slow' | 'medium' | 'fast'
export type Sound = 'none' | 'ping' | 'chime' | 'alert' | 'marimba' | 'glow' | 'own'

export interface StateSettings {
  enabled: boolean
  color: string
  brightness: number
  effect: Effect
  speed: Speed
  transition_ms: number
  hold_seconds: number
  /** Played when the lamps switch to this state. */
  sound: Sound
  /** Name of the chosen file, for the sound `own`. */
  sound_file: string | null
}

export type AgentName = 'claude' | 'codex' | 'opencode' | 'copilot' | 'gemini' | 'kiro' | 'pi' | 'grok' | 'cursor' | 'antigravity' | 'droid' | 'qwen'

/** `after` is what the user still has to do in the agent once connected. */
export const AGENTS: { key: AgentName; name: string; how: string; after: string }[] = [
  {
    key: 'claude',
    name: 'Claude Code',
    how: 'Adds hooks to your user settings. Your other hooks stay untouched.',
    after: 'Covers sessions started from now on.',
  },
  {
    key: 'codex',
    name: 'Codex',
    how: 'Adds hooks to hooks.json in your Codex folder. Your other hooks stay untouched.',
    after: 'Trust the new hooks once: Settings, then Hooks in the Codex app, or /hooks in the Codex CLI. Errors are not shown for Codex.',
  },
  {
    key: 'opencode',
    name: 'OpenCode',
    how: 'Adds one plugin file to your OpenCode plugins folder.',
    after: 'OpenCode loads the plugin by itself.',
  },
  {
    key: 'copilot',
    name: 'Copilot CLI',
    how: 'Adds one hooks file to your Copilot hooks folder.',
    after: 'Covers sessions started from now on. Not yet tried with a real Copilot CLI.',
  },
  {
    key: 'gemini',
    name: 'Gemini CLI',
    how: 'Adds hooks to settings.json in your Gemini folder. Your other hooks stay untouched.',
    after: 'Covers sessions started from now on. Errors are not shown for Gemini CLI. Not yet tried with a real Gemini CLI.',
  },
  {
    key: 'kiro',
    name: 'Kiro CLI',
    how: 'Adds one hooks file to your Kiro hooks folder. Needs Kiro CLI version 3; permission prompts show from 3.4.',
    after: 'Covers sessions started from now on. Errors are not shown for Kiro CLI. Simulated only, not tried with a real Kiro CLI.',
  },
  {
    key: 'pi',
    name: 'Pi',
    how: 'Adds one extension file to your Pi extensions folder.',
    after: 'Covers sessions started from now on. Needs input shows only when an extension asks a question; errors are not shown. Simulated only, not tried with a real Pi.',
  },
  {
    key: 'grok',
    name: 'Grok Build CLI',
    how: 'Adds one hooks file to your Grok hooks folder.',
    after: 'Covers sessions started from now on. Whether permission prompts show as needs input is unconfirmed. Simulated only, not tried with a real Grok Build CLI.',
  },
  {
    key: 'cursor',
    name: 'Cursor',
    how: 'Adds hooks to hooks.json in your Cursor folder. Your other hooks stay untouched.',
    after: 'Shows thinking and finished only: Cursor cannot report working, needs input or errors without a hook that could block it, and thinking starts at the first thought or tool result, not at the prompt. Simulated only, not tried with a real Cursor.',
  },
  {
    key: 'antigravity',
    name: 'Antigravity',
    how: 'Adds one hook set named sessionglow to hooks.json in your Gemini config folder. Your other hooks stay untouched.',
    after: 'Antigravity cannot report needs input or errors, and a conversation stays listed until it has been silent for a while. Simulated only, not tried with a real Antigravity.',
  },
  {
    key: 'droid',
    name: 'Droid',
    how: 'Adds hooks to settings.json in your Factory folder. Your other hooks stay untouched.',
    after: 'Covers sessions started from now on. Errors are not shown, a subagent shows as a session of its own while it runs, and an event you also define in hooks.json there is not reported. Simulated only, not tried with a real Droid.',
  },
  {
    key: 'qwen',
    name: 'Qwen Code',
    how: 'Adds hooks to settings.json in your Qwen folder. Your other hooks stay untouched.',
    after: 'Covers sessions started from now on, with every state. Simulated only, not tried with a real Qwen Code.',
  },
]

export interface QuietHours {
  enabled: boolean
  /** Local time, HH:MM. */
  start: string
  end: string
}

export interface Project {
  path: string
  lights: string[]
}

export interface Aggregation {
  mode: 'priority' | 'per-project'
  projects: Project[]
}

/** "Needs input" gets stronger the longer it goes unanswered. */
export interface Escalation {
  enabled: boolean
  /** Minutes of waiting until step 1: one speed faster, at full brightness. */
  after_minutes: number
  /** Further minutes until step 2, a fast blink; 0 leaves it at step 1. */
  then_after_minutes: number
  /** Play the state's sound again at each step. */
  repeat_sound: boolean
}

/** The state on the PC's own screen. */
export interface Screen {
  style: 'off' | 'edge' | 'bar' | 'lamp'
  /** The id of a `Monitor`; empty: the main screen. */
  monitor: string
  /** Also show thinking, working and compacting. */
  while_working: boolean
  flash_taskbar: boolean
}

export interface Monitor {
  id: string
  width: number
  height: number
  main: boolean
}

export interface Glow {
  style: Screen['style']
  /** The state's name, lower case. */
  name: string
  look: StateSettings
}

export interface Snapshot {
  version: string
  states: Record<StateName, StateSettings>
  hue: {
    paired: boolean
    bridge_host: string | null
    lights: string[]
    max_brightness: number
    leave_off_lamps_off: boolean
    /** Glow up when a session changes its state, as in the Room. */
    glow_on_change: boolean
  }
  /** A lamp of any system follows the sessions. */
  has_lamps: boolean
  quiet_hours: QuietHours
  aggregation: Aggregation
  escalation: Escalation
  /** "Finished" stays lit until the user is back at the PC or looks at sessionglow. */
  done_until_seen: boolean
  /** With `done_until_seen`: the longest "finished" stays, seen or not. */
  done_limit_minutes: number
  /** Which coding agents are connected. */
  agents: Record<AgentName, boolean>
  /** Connected by an older version: reconnecting reports more states. */
  agents_outdated: AgentName[]
  /** The usage gauge is on: our mod is in Claude Code's folder. */
  usage: boolean
  autostart: boolean
  screen: Screen
  /** Desktop notification when a session needs input. */
  notify: boolean
  port: number
  /** Null when the hook endpoint is up; otherwise why it is not. */
  listen_error: string | null
}

export interface Session {
  /** Absent for Claude Code. */
  agent?: AgentName
  project: string
  /** Same for all sessions of one project (same repository or folder). */
  group: string
  /** The worktree's folder name, for a session in a linked git worktree. */
  worktree?: string
  state: 'idle' | StateName
  seconds: number
  /** State changes, oldest first: the state and how long ago it began. */
  history: { state: 'idle' | StateName; seconds_ago: number }[]
  /** Subagents running inside the session right now. */
  subagents: { name?: string; state: 'idle' | StateName; seconds: number }[]
  /** How full the context is, in percent; only with the usage gauge on. */
  context?: number
}

export interface Gauge {
  percent: number
  /** Unix time in seconds. */
  resets_at: number
}

/** Most urgent first: the order lamps pick from and lists sort by. */
export const URGENCY: ('idle' | StateName)[] = ['needs_input', 'plan_ready', 'rate_limited', 'error', 'working', 'thinking', 'compacting', 'done', 'idle']

export interface Status {
  state: 'idle' | StateName
  paused: boolean
  /** Inside quiet hours right now. */
  quiet: boolean
  sessions: Session[]
  last_event_seconds: number | null
  /** How long the longest-waiting session has waited for the user. */
  waiting_seconds?: number
  /** The escalation step that wait has reached: 0 (none), 1 or 2. */
  escalation: number
  usage?: { five_hour: Gauge | null; seven_day: Gauge | null; seconds_ago: number }
}

export interface Lamp {
  id: string
  name: string
  color: boolean
  /** False for on/off-only devices such as plugs: they cannot show a state. */
  dimmable: boolean
  on: boolean
}

export interface Room {
  name: string
  lamps: Lamp[]
}

export interface Bridge {
  host: string
  id: string | null
}

/** Order here is display order; `when` explains the state in the user's terms. */
export const STATES: { key: StateName; name: string; when: string }[] = [
  { key: 'thinking', name: 'Thinking', when: 'Prompt sent, Claude is processing' },
  { key: 'working', name: 'Working', when: 'Claude is running tools' },
  { key: 'compacting', name: 'Compacting', when: 'Claude is shortening a long conversation' },
  { key: 'needs_input', name: 'Needs input', when: 'Permission prompt or question' },
  { key: 'plan_ready', name: 'Plan ready', when: 'A plan waits for your approval' },
  { key: 'done', name: 'Finished', when: 'Turn complete, then lamps restore' },
  { key: 'error', name: 'Error', when: 'Turn failed' },
  { key: 'rate_limited', name: 'Rate limited', when: 'Turn stopped at a usage limit' },
]

export const EFFECTS: { key: Effect; name: string }[] = [
  { key: 'steady', name: 'Steady' },
  { key: 'pulse', name: 'Pulse' },
  { key: 'blink', name: 'Blink' },
  { key: 'flash_once', name: 'Flash once' },
]

export const SOUNDS: { key: Sound; name: string }[] = [
  { key: 'none', name: 'None' },
  { key: 'ping', name: 'Ping' },
  { key: 'chime', name: 'Chime' },
  { key: 'alert', name: 'Alert' },
  { key: 'marimba', name: 'Marimba' },
  { key: 'glow', name: 'Glow' },
  { key: 'own', name: 'Own file' },
]

/** The session cannot go on before the user answers. */
export const waitsForUser = (state: 'idle' | StateName) => state === 'needs_input' || state === 'plan_ready'

export function stateName(state: 'idle' | StateName): string {
  return STATES.find((s) => s.key === state)?.name ?? 'Idle'
}

/** The colour to draw a state with in the UI; "keep" has no colour of its own. */
export function stateColor(snap: Snapshot | null, state: 'idle' | StateName): string {
  if (!snap || state === 'idle') return '#5b6270'
  const color = snap.states[state].color
  return color === 'keep' ? '#e8eaee' : color
}

export function ago(seconds: number): string {
  if (seconds < 5) return 'just now'
  if (seconds < 60) return `${seconds} s`
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min`
  return `${Math.floor(seconds / 3600)} h`
}

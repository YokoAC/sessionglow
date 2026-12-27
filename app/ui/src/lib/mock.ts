// Sample data for running the UI in a plain browser. Never used inside the app.
import { waitsForUser, type AgentName, type Room, type Snapshot, type StateName, type StateSettings, type Status } from './types'

const look = (color: string, effect: StateSettings['effect']): StateSettings => ({
  enabled: true,
  color,
  brightness: 100,
  effect,
  speed: 'slow',
  transition_ms: 400,
  hold_seconds: 30,
  sound: 'none',
  sound_file: null,
})

const defaults = (): Snapshot['states'] => ({
  thinking: look('#2f7bff', 'steady'),
  working: look('#2f7bff', 'steady'),
  compacting: look('#a259ff', 'pulse'),
  needs_input: look('#ff3b30', 'pulse'),
  plan_ready: look('#40c8e0', 'pulse'),
  done: look('#30d158', 'steady'),
  error: look('#ff9500', 'steady'),
  rate_limited: look('#ffd60a', 'steady'),
})

const snap: Snapshot = {
  version: '0.1.0',
  states: defaults(),
  hue: {
    paired: !/unpaired|none/.test(location.search.replace('nanoleaf=none', '')),
    bridge_host: '192.168.1.20',
    lights: /unpaired|none/.test(location.search.replace('nanoleaf=none', '')) ? [] : ['l1', 'l2'],
    max_brightness: 60,
    leave_off_lamps_off: true,
    glow_on_change: false,
  },
  has_lamps: true,
  quiet_hours: { enabled: false, start: '22:00', end: '07:00' },
  aggregation: { mode: 'priority', projects: [] },
  // ?escalation switches both on, for screenshots.
  escalation: { enabled: location.search.includes('escalation'), after_minutes: 2, then_after_minutes: 10, repeat_sound: true },
  done_until_seen: location.search.includes('escalation'),
  done_limit_minutes: 60,
  agents: { claude: true, codex: false, opencode: false, copilot: false, gemini: false, kiro: false, pi: false, grok: false, cursor: false, antigravity: false, droid: false, qwen: false },
  // ?outdated: connected by an older version.
  agents_outdated: location.search.includes('outdated') ? ['claude'] : [],
  usage: location.search.includes('usage'),
  autostart: false,
  notify: false,
  screen: { style: 'off', monitor: '', while_working: false, flash_taskbar: false },
  port: 17360,
  listen_error: null,
}

// ?state=working shows another state, for screenshots.
const params = new URLSearchParams(location.search)
const forced = params.get('state') as Status['state'] | null

// ?sessions=12 fills the room (0 empties it); ?live changes one session's state every few seconds.
const cycle: Status['state'][] = ['thinking', 'working', 'needs_input', 'working', 'done', 'idle', 'error', 'compacting', 'plan_ready', 'rate_limited']
const more: Status['sessions'] = [
  'billing-worker',
  'design-tokens',
  'mobile-app',
  'search-index',
  'data-pipeline',
  'auth-service',
  'landing-page',
  'cli-tools',
  'ml-notebooks',
].map((project, i) => ({
  project,
  group: project,
  state: cycle[i % cycle.length],
  seconds: 7 + i * 83,
  agent: (['claude', 'gemini', 'opencode'] as const)[i % 3],
  history: [{ state: cycle[i % cycle.length], seconds_ago: 7 + i * 83 }],
  subagents: i % 4 === 1 ? [{ name: 'Plan', state: 'thinking', seconds: 5 }] : [],
}))

const status: Status = {
  state: forced ?? 'needs_input',
  paused: false,
  quiet: false,
  sessions: [
    {
      project: 'webshop-api',
      group: 'webshop',
      state: forced ?? 'needs_input',
      seconds: 12,
      history: [
        { state: 'idle', seconds_ago: 1500 },
        { state: 'thinking', seconds_ago: 700 },
        { state: 'working', seconds_ago: 640 },
        { state: 'thinking', seconds_ago: 420 },
        { state: 'working', seconds_ago: 380 },
        { state: 'done', seconds_ago: 200 },
        { state: 'idle', seconds_ago: 170 },
        { state: 'thinking', seconds_ago: 90 },
        { state: 'working', seconds_ago: 60 },
        { state: forced ?? 'needs_input', seconds_ago: 12 },
      ],
      subagents: [
        { name: 'Explore', state: 'working', seconds: 8 },
        { state: 'thinking', seconds: 3 },
      ],
    },
    {
      project: 'docs-site',
      group: 'docs',
      state: 'working',
      seconds: 130,
      agent: 'codex',
      history: [
        { state: 'idle', seconds_ago: 400 },
        { state: 'thinking', seconds_ago: 300 },
        { state: 'working', seconds_ago: 130 },
      ],
      subagents: [],
    },
    {
      project: 'infra-scripts',
      group: 'infra',
      state: 'done',
      seconds: 2,
      history: [
        { state: 'idle', seconds_ago: 2400 },
        { state: 'thinking', seconds_ago: 610 },
        { state: 'working', seconds_ago: 580 },
        { state: 'error', seconds_ago: 330 },
        { state: 'thinking', seconds_ago: 250 },
        { state: 'working', seconds_ago: 200 },
        { state: 'done', seconds_ago: 2 },
      ],
      subagents: [],
    },
    // Two more sessions of webshop-api: one in a worktree, one in the same folder.
    {
      project: 'webshop-api',
      group: 'webshop',
      worktree: 'fix-login-3f9a21',
      state: 'working',
      seconds: 40,
      history: [
        { state: 'idle', seconds_ago: 520 },
        { state: 'thinking', seconds_ago: 500 },
        { state: 'working', seconds_ago: 40 },
      ],
      subagents: [{ name: 'general-purpose', state: 'working', seconds: 20 }],
    },
    {
      project: 'webshop-api',
      group: 'webshop',
      state: 'idle',
      seconds: 240,
      history: [
        { state: 'idle', seconds_ago: 800 },
        { state: 'thinking', seconds_ago: 300 },
        { state: 'done', seconds_ago: 270 },
        { state: 'idle', seconds_ago: 240 },
      ],
      subagents: [],
    },
  ]
    .concat(more as never[])
    .slice(0, Number(params.get('sessions') ?? (forced ? 1 : 5))) as Status['sessions'],
  last_event_seconds: 3,
  escalation: 0,
}

// ?usage shows the gauge; ?usage=93 a nearly used up one; ?usage=none is on without figures.
if (params.has('usage') && params.get('usage') !== 'none') {
  const soon = Math.round(Date.now() / 1000)
  status.usage = {
    five_hour: { percent: Number(params.get('usage')) || 24, resets_at: soon + 5400 },
    seven_day: { percent: 41, resets_at: soon + 260000 },
    seconds_ago: 130,
  }
  status.sessions.forEach((s, i) => i !== 1 && (s.context = [38, 0, 91, 12, 64][i % 5]))
}

// ?waiting=12 lets the first session need input for 12 minutes.
const waiting = Number(params.get('waiting') ?? 0) * 60
if (waiting && status.sessions[0]) {
  Object.assign(status.sessions[0], {
    state: 'needs_input',
    seconds: waiting,
    history: [
      { state: 'idle', seconds_ago: waiting + 300 },
      { state: 'thinking', seconds_ago: waiting + 90 },
      { state: 'working', seconds_ago: waiting + 60 },
      { state: 'needs_input', seconds_ago: waiting },
    ],
  })
}

/** The wait and its escalation step, by the core's rule (config::Escalation::level). */
function wait_status(): Pick<Status, 'waiting_seconds' | 'escalation'> {
  const waits = status.sessions.filter((s) => waitsForUser(s.state)).map((s) => s.seconds)
  if (!waits.length || status.paused) return { escalation: 0 }
  const seconds = Math.max(...waits)
  const { enabled, after_minutes, then_after_minutes } = snap.escalation
  const first = after_minutes * 60
  const step = !enabled || seconds < first ? 0 : !then_after_minutes || seconds < first + then_after_minutes * 60 ? 1 : 2
  return { waiting_seconds: seconds, escalation: step }
}

if (params.has('live')) {
  let turn = 0
  setInterval(() => {
    const session = status.sessions[1]
    if (session) Object.assign(session, { state: cycle[turn++ % cycle.length], seconds: 0 })
  }, 4000)
}

const rooms: Room[] = [
  {
    name: 'Office',
    lamps: [
      { id: 'l1', name: 'Desk lamp', color: true, dimmable: true, on: true },
      { id: 'l2', name: 'Shelf light strip', color: true, dimmable: true, on: true },
      { id: 'l3', name: 'Ceiling light', color: false, dimmable: true, on: true },
    ],
  },
  {
    name: 'Living room',
    lamps: [
      { id: 'l4', name: 'Floor lamp', color: true, dimmable: true, on: false },
      { id: 'l6', name: 'Reading plug', color: false, dimmable: false, on: true },
      { id: 'l5', name: 'TV backlight', color: true, dimmable: true, on: true },
    ],
  },
]

// Home Assistant: ?ha=off starts unconnected.
const ha = {
  url: params.get('ha') === 'off' || params.has('none') ? null : 'http://homeassistant.local:8123',
  lights: ['light.desk_lamp'],
  local: true,
}
const haLights = [
  { id: 'light.ceiling', name: 'Ceiling', color: false, dimmable: true, on: true, available: true },
  { id: 'light.desk_lamp', name: 'Desk lamp', color: true, dimmable: true, on: true, available: true },
  { id: 'light.garden_spots', name: 'Garden spots', color: true, dimmable: true, on: false, available: false },
  { id: 'light.reading_plug', name: 'Reading plug', color: false, dimmable: false, on: true, available: true },
  { id: 'light.shelf_strip', name: 'Shelf strip', color: true, dimmable: true, on: false, available: true },
]
// ?none starts with no lamp system connected.
const none = params.has('none')
const wled = none ? [] : [
  { host: '192.168.1.50', name: 'Desk strip', leds: 60, color: true, on: true, error: null as string | null, selected: true },
  { host: 'wled-shelf.local', name: 'wled-shelf.local', leds: 0, color: false, on: false, error: 'timed out', selected: false },
]
// ?ikea shows a connected Dirigera hub.
const ikea = { paired: params.has('ikea'), host: '192.168.1.30' as string | null, lights: ['i1'] }
const lifxBulb = (serial: string, host: number, label: string, color: boolean) => ({
  serial,
  address: `192.168.1.${host}:56700`,
  label,
  color,
  selected: false,
})
// ?lifx starts with two bulbs already found.
const lifxBulbs = params.has('lifx')
  ? [{ ...lifxBulb('d073d5112233', 30, 'Desk bulb', true), selected: true }, lifxBulb('d073d5445566', 31, 'Hallway', false)]
  : []

let tick: (secondsLeft: number) => void = () => {}
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms))

export function onPairTick(handler: (secondsLeft: number) => void) {
  tick = handler
  return () => (tick = () => {})
}

let govee = {
  devices: none ? [] : [{ id: '1F:80:C5:32:32:36:72:4E', ip: '192.168.1.23', sku: 'H6076' }],
  paused: [] as string[],
}

export async function invoke(cmd: string, args: Record<string, any> = {}): Promise<unknown> {
  if (cmd.startsWith('nanoleaf_')) return (await import('./lamps/nanoleaf.mock')).invoke(cmd, args)
  switch (cmd) {
    case 'snapshot':
      snap.has_lamps =
        [snap.hue.lights, wled.filter((d) => d.selected), lifxBulbs.filter((b) => b.selected), govee.devices].some((l) => l.length) ||
        (!!ha.url && ha.lights.length > 0)
      return structuredClone(snap)
    case 'status':
      return structuredClone({ ...status, ...wait_status(), state: status.paused ? 'idle' : status.state })
    case 'set_state':
      snap.states[args.name as StateName] = args.settings
      return
    case 'reset_state':
      return (snap.states[args.name as StateName] = defaults()[args.name as StateName])
    case 'set_hue_options':
      Object.assign(snap.hue, args.options)
      return
    case 'set_lights':
      snap.hue.lights = args.ids
      return
    case 'set_quiet_hours':
      snap.quiet_hours = args.quiet
      return
    case 'set_escalation':
      snap.escalation = args.escalation
      return
    case 'set_done_until_seen':
      snap.done_until_seen = args.enabled
      snap.done_limit_minutes = args.limitMinutes
      return
    case 'set_aggregation':
      snap.aggregation = args.aggregation
      return
    case 'lifx_bulbs':
      return structuredClone(lifxBulbs)
    case 'lifx_discover':
      await wait(900)
      if (!lifxBulbs.length) lifxBulbs.push(lifxBulb('d073d5112233', 30, 'Desk bulb', true), lifxBulb('d073d5445566', 31, 'Hallway', false))
      return structuredClone(lifxBulbs)
    case 'lifx_add':
      await wait(400)
      if (!args.host.startsWith('192.168.')) throw 'No LIFX bulb answered at that address.'
      lifxBulbs.push(lifxBulb('d073d5778899', lifxBulbs.length + 40, 'Bookshelf', true))
      return structuredClone(lifxBulbs)
    case 'lifx_select':
      for (const bulb of lifxBulbs) bulb.selected = args.serials.includes(bulb.serial)
      return
    case 'lifx_remove':
      lifxBulbs.splice(lifxBulbs.findIndex((b) => b.serial === args.serial), 1)
      return
    case 'pick_sound':
      return 'desk-bell.mp3'
    case 'pick_folder':
      return 'C:\\Development\\webshop-api'
    case 'lamps':
      await wait(300)
      return rooms
    case 'discover':
      await wait(900)
      return [{ host: '192.168.1.20', id: '001788fffe123456' }]
    case 'pair':
      for (let left = 30; left > 26; left--) {
        tick(left)
        await wait(1000)
      }
      snap.hue.paired = true
      snap.hue.bridge_host = args.host
      return
    case 'wled_devices':
      return structuredClone(wled)
    case 'wled_discover':
      await wait(900)
      return [{ host: '192.168.1.51', name: 'Monitor backlight', leds: 30, color: true, on: false, error: null }]
    case 'wled_add':
      if (!/^[\w.:-]+$/.test(args.host)) throw `No WLED device answered at ${args.host}: sample data`
      wled.push({ host: args.host, name: 'Monitor backlight', leds: 30, color: true, on: false, error: null, selected: true })
      return
    case 'wled_remove':
      wled.splice(wled.findIndex((d) => d.host === args.host), 1)
      return
    case 'wled_select':
      wled.forEach((d) => d.host === args.host && (d.selected = args.enabled))
      return
    case 'ikea_status':
      return structuredClone(ikea)
    case 'ikea_discover':
      await wait(900)
      return [{ host: '192.168.1.30', id: 'gw2-a1b2c3d4e5f6' }]
    case 'ikea_pair':
      for (let left = 60; left > 56; left--) {
        tick(left)
        await wait(1000)
      }
      Object.assign(ikea, { paired: true, host: args.host })
      return
    case 'ikea_lamps':
      await wait(300)
      return [
        { id: 'i1', name: 'Bookshelf bulb', color: true, dimmable: true, on: true },
        { id: 'i2', name: 'Window lamp', color: false, dimmable: true, on: false },
      ]
    case 'ikea_set_lights':
      ikea.lights = args.ids
      return
    case 'ikea_disconnect':
      Object.assign(ikea, { paired: false, host: null, lights: [] })
      return
    case 'hue_disconnect':
      Object.assign(snap.hue, { paired: false, bridge_host: null, lights: [] })
      return
    case 'set_paused':
      status.paused = args.paused
      return
    case 'hooks_install':
      snap.agents[args.agent as AgentName] = true
      snap.agents_outdated = snap.agents_outdated.filter((a) => a !== args.agent)
      return
    case 'hooks_uninstall':
      snap.agents[args.agent as AgentName] = false
      return
    case 'set_usage':
      snap.usage = args.enabled
      return
    case 'screens':
      return [
        { id: 'left', width: 1920, height: 1080, main: false },
        { id: 'right', width: 2560, height: 1440, main: true },
      ]
    case 'set_screen':
      snap.screen = args.screen
      return
    // ?style=bar&state=done#glow shows the screen signal alone.
    case 'screen_look': {
      const state = (forced ?? 'needs_input') as StateName
      return { style: params.get('style') ?? 'edge', name: state.replace('_', ' '), look: snap.states[state] }
    }
    case 'set_notify':
      snap.notify = args.enabled
      return
    // ?update: a newer version is out; ?offline: GitHub cannot be reached.
    case 'check_update':
      if (params.has('offline')) throw 'Could not reach GitHub. Check your internet connection.'
      return params.has('update') ? '0.2.0' : null
    case 'open_download_page':
      return
    case 'set_autostart':
      snap.autostart = args.enabled
      return
    case 'ha_status':
      return structuredClone(ha)
    case 'ha_is_local':
      return /\/\/(localhost|127\.|10\.|192\.168\.|[^/.]+(:|\/|$)|[^/]+\.local)/.test(args.url)
    case 'ha_connect':
      await wait(600)
      if (args.token === 'wrong') throw 'Home Assistant did not accept the access token.'
      Object.assign(ha, { url: args.url, local: await invoke('ha_is_local', args) })
      return 'Home (Home Assistant 2026.10.0)'
    case 'ha_test':
      await wait(300)
      return 'Home (Home Assistant 2026.10.0)'
    case 'ha_lights':
      await wait(300)
      return haLights
    case 'ha_set_lights':
      ha.lights = args.ids
      return
    case 'ha_disconnect':
      Object.assign(ha, { url: null, lights: [] })
      return
    case 'govee_lamps':
      await wait(args.scan ? 900 : 150)
      return structuredClone({
        config: govee,
        lamps: [
          { id: '1F:80:C5:32:32:36:72:4E', ip: '192.168.1.23', sku: 'H6076', on: true },
          { id: '2A:11:C5:32:32:36:9C:01', ip: '192.168.1.31', sku: 'H61A2', on: false },
          { id: '7C:40:C5:32:32:36:11:5B', ip: '192.168.1.44', sku: 'H6008', on: null },
        ].filter((l) => args.scan || govee.devices.some((d) => d.id === l.id)),
      })
    case 'govee_add':
      await wait(600)
      if (!/^(192\.168|10)\./.test(args.ip)) throw `No Govee device answered at ${args.ip}. Check that LAN Control is switched on for it in the Govee Home app.`
      return { id: args.ip, ip: args.ip, sku: '' }
    case 'set_govee':
      govee = args.govee
      return
    default:
      await wait(150)
  }
}

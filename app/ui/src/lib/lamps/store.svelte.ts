// Lamps of every connected system, shared by "All lamps" and the system tabs.
import { call, message } from '../api'
import { app } from '../store.svelte'
import type { Lamp, Room } from '../types'

export type SystemKey = 'hue' | 'ha' | 'wled' | 'ikea' | 'lifx' | 'govee' | 'nanoleaf'

export interface HaLight extends Lamp {
  available: boolean
}

export interface WledDevice {
  host: string
  name: string
  leds: number
  color: boolean
  on: boolean
  /** Why the device could not be read, if it could not. */
  error: string | null
}

export interface LifxBulb {
  serial: string
  address: string
  label: string
  color: boolean
  selected: boolean
}

export interface GoveeDevice {
  id: string
  ip: string
  sku: string
}

export interface NanoleafDevice {
  id: string
  name: string
  model: string
  address: string
  enabled: boolean
  /** null when the device did not answer; `problem` says why. */
  on: boolean | null
  problem: string | null
}

export const lamps = $state({
  rooms: [] as Room[],
  ha: { url: null as string | null, lights: [] as string[], local: true },
  haLights: [] as HaLight[],
  wled: [] as (WledDevice & { selected: boolean })[],
  ikea: { paired: false, host: null as string | null, lights: [] as string[] },
  ikeaLamps: [] as Lamp[],
  lifx: [] as LifxBulb[],
  govee: { devices: [] as GoveeDevice[], paused: [] as string[] },
  /** Added and, after a search, newly found lamps; `on` is null without an answer. */
  goveeLamps: [] as (GoveeDevice & { on: boolean | null })[],
  nanoleaf: [] as NanoleafDevice[],
  /** Why a system's lamps could not be read or changed. */
  errors: {} as Partial<Record<SystemKey, string>>,
  loading: {} as Partial<Record<SystemKey, boolean>>,
})

// A load that started before the latest change of its system must not undo it on screen.
const turn: Partial<Record<SystemKey, number>> = {}
const next = (key: SystemKey) => (turn[key] = (turn[key] ?? 0) + 1)

const loaders: Record<SystemKey, () => Promise<() => void>> = {
  hue: async () => {
    const rooms = app.snap!.hue.paired ? await call<Room[]>('lamps') : []
    return () => (lamps.rooms = rooms)
  },
  ha: async () => {
    lamps.ha = await call<typeof lamps.ha>('ha_status')
    const lights = lamps.ha.url ? await call<HaLight[]>('ha_lights') : []
    return () => (lamps.haLights = lights)
  },
  wled: async () => {
    const devices = await call<typeof lamps.wled>('wled_devices')
    return () => (lamps.wled = devices)
  },
  ikea: async () => {
    lamps.ikea = await call<typeof lamps.ikea>('ikea_status')
    const lights = lamps.ikea.paired ? await call<Lamp[]>('ikea_lamps') : []
    return () => (lamps.ikeaLamps = lights)
  },
  lifx: async () => {
    const bulbs = await call<LifxBulb[]>('lifx_bulbs')
    return () => (lamps.lifx = bulbs)
  },
  govee: () => readGovee(false),
  nanoleaf: async () => {
    const devices = await call<NanoleafDevice[]>('nanoleaf_devices')
    return () => (lamps.nanoleaf = devices)
  },
}

async function readGovee(scan: boolean) {
  const found = await call<{ config: typeof lamps.govee; lamps: typeof lamps.goveeLamps }>('govee_lamps', { scan })
  return () => {
    lamps.govee = found.config
    lamps.goveeLamps = found.lamps
  }
}

export async function load(key: SystemKey, read = loaders[key]) {
  const mine = next(key)
  lamps.loading[key] = true
  let error = ''
  let show = () => {}
  try {
    show = await read()
  } catch (e) {
    error = message(e)
  }
  if (mine !== turn[key]) return
  show()
  lamps.errors[key] = error
  lamps.loading[key] = false
}

export const loadAll = () => (Object.keys(loaders) as SystemKey[]).forEach((key) => load(key))
export const searchGovee = () => load('govee', () => readGovee(true))

/** Send a change that is already on screen. */
export async function change(key: SystemKey, cmd: string, args: Record<string, unknown>) {
  next(key)
  lamps.loading[key] = false
  try {
    await call(cmd, args)
    lamps.errors[key] = ''
  } catch (e) {
    lamps.errors[key] = message(e)
  }
}

export const saveGovee = () => change('govee', 'set_govee', { govee: $state.snapshot(lamps.govee) })

const PRODUCTS: Record<string, string> = {
  NL22: 'Light Panels',
  NL29: 'Canvas',
  NL42: 'Shapes',
  NL52: 'Elements',
  NL59: 'Lines',
}
export const product = (model: string | null) => (model && PRODUCTS[model.slice(0, 4)]) || model || 'Nanoleaf device'

const kind = (color: boolean) => (color ? 'Colour' : 'White, shows brightness and effects only')
const off = (on: boolean) => (on ? '' : ', switched off')
export const wledKind = (d: WledDevice) => `${d.leds} LEDs, ${kind(d.color).toLowerCase()}${off(d.on)}`
export const goveeName = (d: GoveeDevice) => `${d.sku || 'Govee lamp'} at ${d.ip}`

const lampDetail = (l: Lamp) => (l.dimmable ? kind(l.color) + off(l.on) : 'On/off only, cannot show states')
const without = (list: string[], id: string, add: boolean) => [...list.filter((x) => x !== id), ...(add ? [id] : [])]

/** One lamp in "All lamps". */
export interface Row {
  id: string
  name: string
  detail: string
  /** Why the lamp cannot be used right now, instead of `detail`. */
  problem?: string
  follows: boolean
  usable: boolean
  toggle: (on: boolean) => void
  /** Command that makes the lamp show itself. */
  identify?: string
}

const ROWS: Record<SystemKey, () => Row[]> = {
  hue: () =>
    lamps.rooms.flatMap((room) =>
      room.lamps.map((l) => ({
        id: l.id,
        name: l.name,
        detail: `${room.name}. ${lampDetail(l)}`,
        follows: l.dimmable && app.snap!.hue.lights.includes(l.id),
        usable: l.dimmable,
        toggle: (on) => {
          app.snap!.hue.lights = without(app.snap!.hue.lights, l.id, on)
          change('hue', 'set_lights', { ids: $state.snapshot(app.snap!.hue.lights) })
        },
        identify: l.dimmable ? 'identify' : undefined,
      })),
    ),
  ha: () =>
    lamps.haLights.map((l) => ({
      id: l.id,
      name: l.name,
      detail: lampDetail(l),
      problem: l.available ? undefined : 'Not available in Home Assistant right now',
      follows: l.dimmable && lamps.ha.lights.includes(l.id),
      usable: l.dimmable,
      toggle: (on) => {
        lamps.ha.lights = without(lamps.ha.lights, l.id, on)
        change('ha', 'ha_set_lights', { ids: $state.snapshot(lamps.ha.lights) })
      },
    })),
  wled: () =>
    lamps.wled.map((d) => ({
      id: d.host,
      name: d.name,
      detail: wledKind(d),
      problem: d.error ? `Not reachable at ${d.host}` : undefined,
      follows: d.selected,
      usable: true,
      toggle: (on) => {
        d.selected = on
        change('wled', 'wled_select', { host: d.host, enabled: on })
      },
    })),
  ikea: () =>
    lamps.ikeaLamps.map((l) => ({
      id: l.id,
      name: l.name,
      detail: lampDetail(l),
      follows: l.dimmable && lamps.ikea.lights.includes(l.id),
      usable: l.dimmable,
      toggle: (on) => {
        lamps.ikea.lights = without(lamps.ikea.lights, l.id, on)
        change('ikea', 'ikea_set_lights', { ids: $state.snapshot(lamps.ikea.lights) })
      },
    })),
  lifx: () =>
    lamps.lifx.map((b) => ({
      id: b.serial,
      name: b.label || 'Unnamed bulb',
      detail: kind(b.color),
      follows: b.selected,
      usable: true,
      toggle: (on) => {
        b.selected = on
        change('lifx', 'lifx_select', { serials: lamps.lifx.filter((x) => x.selected).map((x) => x.serial) })
      },
    })),
  govee: () =>
    lamps.govee.devices.map((d) => {
      const on = lamps.goveeLamps.find((l) => l.id === d.id)?.on
      return {
        id: d.id,
        name: goveeName(d),
        detail: on === false ? 'Switched off' : 'Switched on',
        problem: on == null ? 'Does not answer. Is it plugged in, and is LAN Control switched on?' : undefined,
        follows: !lamps.govee.paused.includes(d.id),
        usable: true,
        toggle: (follow) => {
          lamps.govee.paused = without(lamps.govee.paused, d.id, !follow)
          saveGovee()
        },
      }
    }),
  nanoleaf: () =>
    lamps.nanoleaf.map((d) => ({
      id: d.id,
      name: d.name,
      detail: product(d.model) + off(d.on !== false),
      problem: d.problem ? `Not answering: ${d.problem}` : undefined,
      follows: d.enabled,
      usable: true,
      toggle: (on) => {
        d.enabled = on
        change('nanoleaf', 'nanoleaf_select', { id: d.id, enabled: on })
      },
      identify: d.problem ? undefined : 'nanoleaf_identify',
    })),
}

export const rows = (key: SystemKey) => ROWS[key]()

export function connected(key: SystemKey): boolean {
  switch (key) {
    case 'hue':
      return app.snap!.hue.paired
    case 'ha':
      return !!lamps.ha.url
    case 'ikea':
      return lamps.ikea.paired
    case 'govee':
      return lamps.govee.devices.length > 0
    default:
      return lamps[key].length > 0
  }
}

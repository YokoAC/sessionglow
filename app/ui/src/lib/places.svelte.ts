// Where the user hung the lamps of the Room, kept on this PC between starts.
// Projects are known by their opaque group id only: no name, no path.

export interface Place {
  /** Percent of the room's width. */
  x: number
  /** Size of the lamp, which is also how near it stands. */
  s: number
  /** How far the bulb hangs above eye level, at the front of the room. */
  up?: number
  /** The project this one hangs together with; that project's place counts then. */
  with?: string
}

const KEY = 'room-places'
/** The horizon, in percent from the top: everything far away shrinks towards it. */
const EYE = 52
/** How far above it a bulb hangs unless the user changes it. */
export const UP = 28

function read(): Record<string, Place> {
  try {
    const all: Record<string, Place & { bulb?: number }> = JSON.parse(localStorage.getItem(KEY) ?? '{}') ?? {}
    // The first version kept the bulb's height in percent from the top.
    for (const p of Object.values(all)) if (p.bulb !== undefined) p.up ??= (EYE - p.bulb) / p.s
    return all
  } catch {
    return {}
  }
}

export const places = $state({ of: read() })

export function savePlaces() {
  try {
    localStorage.setItem(KEY, JSON.stringify(places.of))
  } catch {
    // Storage is full or off: the places hold until the window closes.
  }
}

export function resetPlaces() {
  places.of = {}
  savePlaces()
}

const clamp = (value: number, low: number, high: number) => Math.min(high, Math.max(low, value))

/** The project under whose id a project's lamps hang. */
export const home = (group: string) => places.of[group]?.with ?? group

/** Hang `group`, and all that hangs with it, together with `target`. */
export function join(group: string, target: string) {
  for (const [id, place] of Object.entries(places.of)) if (id === group || place.with === group) place.with = target
  savePlaces()
}

export function separate(target: string) {
  for (const place of Object.values(places.of)) if (place.with === target) delete place.with
  savePlaces()
}

/** Keep a lamp inside the room and its bulb above its name. */
export function within(place: Place): Place {
  const up = place.up === undefined ? undefined : clamp(place.up, -10, 40)
  return { x: clamp(place.x, 6, 94), s: clamp(place.s, 0.3, 1), up }
}

export const floorOf = (s: number) => EYE + s * 40
export const bulbOf = (s: number, up = UP) => EYE - s * up

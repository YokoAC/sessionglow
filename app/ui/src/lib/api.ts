// One door to the Rust side. Outside the Tauri window (plain browser, for
// design work) the same calls go to an in-memory mock.

import type { Glow } from './types'

type Invoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>

const inTauri = '__TAURI_INTERNALS__' in window
let invoke: Invoke | undefined

export async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  invoke ??= inTauri
    ? (await import('@tauri-apps/api/core')).invoke
    : (await import('./mock')).invoke
  return (await invoke(cmd, args)) as T
}

/** Seconds left while waiting for the link button. Returns an unsubscribe function. */
export async function onPairTick(handler: (secondsLeft: number) => void): Promise<() => void> {
  if (inTauri) {
    const { listen } = await import('@tauri-apps/api/event')
    return listen<number>('pair-tick', (event) => handler(event.payload))
  }
  return (await import('./mock')).onPairTick(handler)
}

/** What the screen signal should show from now on. Returns an unsubscribe function. */
export async function onGlow(handler: (glow: Glow | null) => void): Promise<() => void> {
  if (!inTauri) return () => {}
  const { listen } = await import('@tauri-apps/api/event')
  return listen<Glow | null>('glow', (event) => handler(event.payload))
}

/** Commands reject with a plain message string. */
export function message(error: unknown): string {
  return typeof error === 'string' ? error : error instanceof Error ? error.message : String(error)
}

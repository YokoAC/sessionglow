// The one piece of shared UI state: what the Rust side last told us.
import { call } from './api'
import type { Snapshot, Status } from './types'

export const app = $state({
  snap: null as Snapshot | null,
  status: { state: 'idle', paused: false, quiet: false, sessions: [], last_event_seconds: null, escalation: 0 } as Status,
})

export async function reload() {
  app.snap = await call<Snapshot>('snapshot')
}

export async function poll() {
  app.status = await call<Status>('status')
}

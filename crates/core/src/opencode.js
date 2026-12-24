// sessionglow plugin for OpenCode: reports session state to the sessionglow app
// on this computer (127.0.0.1 only). It sends the session id, the event name
// and the working folder; never prompts, messages or tool input.
// Installed by sessionglow. Delete this file to remove it.
const url = "http://127.0.0.1:__PORT__/hook?agent=opencode"

const send = (session_id, name, cwd) => {
  if (!session_id) return
  fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ session_id, hook_event_name: "opencode." + name, cwd }),
  }).catch(() => {}) // sessionglow not running: nothing to do
}

// Bus event type -> the name sessionglow knows. Streaming events are not forwarded.
const names = {
  "session.created": "session.created",
  "session.deleted": "session.deleted",
  "session.idle": "session.idle",
  "session.status": "session.status",
  "session.execution.failed": "session.error",
  "permission.asked": "permission.asked",
  "permission.replied": "permission.replied",
}

// shortcut: written for OpenCode's plugin API of December 2026 (default export
// with id and setup); the older "export const X = async () => hooks" format is
// not supported, add it back if users on old versions ask.
export default {
  id: "sessionglow",
  setup: async (ctx) => {
    const cwd = String(ctx.location?.directory ?? "")
    // One failing registration must not take the others down.
    const attempt = async (register) => {
      try {
        await register()
      } catch {}
    }
    await attempt(() => ctx.tool.hook("execute.before", (e) => send(e.sessionID, "tool.execute.before", cwd)))
    await attempt(() => ctx.tool.hook("execute.after", (e) => send(e.sessionID, "tool.execute.after", cwd)))
    await attempt(() => ctx.session.hook("prompt", (e) => send(e.sessionID, "session.status.busy", cwd)))
    await attempt(() => ctx.session.hook("experimental.idle", (e) => send(e.sessionID, "session.idle", cwd)))

    const stop = new AbortController()
    ;(async () => {
      try {
        for await (const event of ctx.event.subscribe({ types: Object.keys(names), signal: stop.signal })) {
          const name = names[event?.type]
          if (!name) continue
          const p = event.properties ?? event.data ?? event
          const status = name === "session.status" ? "." + (p.status?.type ?? "unknown") : ""
          send(p.sessionID, name + status, String(p.location?.directory ?? cwd))
        }
      } catch {}
    })()
    return () => stop.abort()
  },
}

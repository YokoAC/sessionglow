// sessionglow extension for Pi: reports session state to the sessionglow app
// on this computer (127.0.0.1 only). It sends the session id, the event name
// and the working folder; never prompts, messages or tool input.
// Installed by sessionglow. Delete this file to remove it.
const url = "http://127.0.0.1:__PORT__/hook?agent=pi"

export default function (pi) {
  // True between agent_start and agent_settled: a prompt that closes outside
  // a run leaves the session idle, not thinking.
  let busy = false

  const send = (name, ctx) => {
    try {
      const session_id = ctx.sessionManager.getSessionId()
      if (!session_id) return
      fetch(url, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ session_id, hook_event_name: "pi." + name, cwd: ctx.cwd }),
        signal: AbortSignal.timeout(2000),
      }).catch(() => {}) // sessionglow not running: nothing to do
    } catch {}
  }

  // Only events Pi treats as notifications: it ignores what these handlers
  // return, and none of them waits for sessionglow. `input`, `tool_call` and
  // the `before_` events can change what Pi does and are left alone.
  pi.on("session_start", (_event, ctx) => send("session_start", ctx))
  pi.on("agent_start", (_event, ctx) => {
    busy = true
    send("agent_start", ctx)
  })
  pi.on("tool_execution_start", (_event, ctx) => send("tool_execution_start", ctx))
  pi.on("tool_execution_end", (_event, ctx) => send("tool_execution_end", ctx))
  pi.on("ui_prompt_start", (_event, ctx) => send("ui_prompt_start", ctx))
  pi.on("ui_prompt_end", (_event, ctx) => send(busy ? "ui_prompt_end" : "idle", ctx))
  pi.on("agent_settled", (event, ctx) => {
    busy = false
    send(event?.aborted ? "agent_aborted" : "agent_settled", ctx)
  })
  pi.on("session_shutdown", (_event, ctx) => send("session_shutdown", ctx))
}

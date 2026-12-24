// sessionglow mod for Claude Code: passes the plan limits and the context fill
// to the sessionglow app on this computer (127.0.0.1 only). It sends the session
// id, percentages and reset times; it never reads prompts, messages or tools.
// Installed by sessionglow. Switch it off there: Connectors, Claude Code, Settings.
const url = 'http://127.0.0.1:__PORT__/usage'

const send = async ($, { context, rateLimits }) => {
  const limit = (kind) => {
    const found = rateLimits.find((l) => l.kind === kind)
    return found?.resetsAt && { used_percentage: found.percentUsed, resets_at: Math.floor(Date.parse(found.resetsAt) / 1000) }
  }
  const [five_hour, seven_day] = [limit('five_hour'), limit('seven_day')]
  // A fresh session has no figures yet: do not make it wait for a request.
  if (!five_hour && !seven_day && context.percent === undefined) return
  const body = JSON.stringify({
    session_id: await $.session.id(),
    context_window: { used_percentage: context.percent },
    // Without a reading, the limits another session reported stay.
    rate_limits: five_hour || seven_day ? { five_hour, seven_day } : undefined,
  })
  await $.http.fetch(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body, timeoutMs: 2000 })
}

export function register(on) {
  // Whatever happens here, the session goes on: sessionglow may not be running.
  on('session.start', async ($, e, next) => {
    const result = await next(e)
    await $.session.usage().then((usage) => send($, usage)).catch(() => {})
    return result
  })
  // Claude Code raises this when one of the figures has moved.
  on('session.measure', async ($, e, next) => {
    await send($, e).catch(() => {})
    return next(e)
  })
}

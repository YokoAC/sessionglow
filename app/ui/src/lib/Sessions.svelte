<script lang="ts">
  import { call, message } from './api'
  import { app, poll } from './store.svelte'
  import { AGENTS, URGENCY, ago, stateColor, stateName, waitsForUser, type Session } from './types'

  const snap = $derived(app.snap!)
  const status = $derived(app.status)
  const count = $derived(status.sessions.length)

  let error = $state('')
  let busy = $state(false)

  async function pause(paused: boolean) {
    busy = true
    try {
      await call('set_paused', { paused })
      error = ''
    } catch (e) {
      error = message(e)
    }
    await poll()
    busy = false
  }

  /** How far back the timeline reaches. */
  const WINDOW = 15 * 60

  const rank = (s: { state: Session['state'] }) => URGENCY.indexOf(s.state)
  // Most urgent first, then the one that has waited longest.
  const sessions = $derived([...status.sessions].sort((a, b) => rank(a) - rank(b) || b.seconds - a.seconds))

  // One entry per project, in the order of its most urgent session.
  const groups = $derived([...Map.groupBy(sessions, (s) => s.group).values()])

  const counts = $derived(
    URGENCY.map((state) => ({ state, n: status.sessions.filter((s) => s.state === state).length })).filter((c) => c.n > 0),
  )

  /** History as bars: each state's share of the window, oldest first. */
  function bars(session: Session) {
    const out: { state: Session['state']; seconds: number }[] = []
    session.history.forEach((span, i) => {
      const from = Math.min(span.seconds_ago, WINDOW)
      const to = Math.min(session.history[i + 1]?.seconds_ago ?? 0, WINDOW)
      if (from > to) out.push({ state: span.state, seconds: from - to })
    })
    return out
  }

  /** The same history in words, for screen readers and the tooltip. */
  function summary(session: Session): string {
    const total = new Map<Session['state'], number>()
    for (const bar of bars(session)) total.set(bar.state, (total.get(bar.state) ?? 0) + bar.seconds)
    const parts = URGENCY.filter((s) => total.has(s)).map((s) => `${stateName(s).toLowerCase()} ${ago(total.get(s)!)}`)
    return parts.length ? `Last 15 minutes: ${parts.join(', ')}` : 'No history yet'
  }

  const gauges = $derived(
    [
      { name: '5 hours', gauge: status.usage?.five_hour },
      { name: '7 days', gauge: status.usage?.seven_day },
    ].filter((g) => snap.usage && g.gauge),
  )

  /** When a limit starts over: the time today, else the weekday too. */
  function resets(at: number) {
    const date = new Date(at * 1000)
    const today = date.toDateString() === new Date().toDateString()
    return date.toLocaleString('en-GB', { weekday: today ? undefined : 'short', hour: '2-digit', minute: '2-digit' })
  }

  const agentName = (session: Session) => AGENTS.find((a) => a.key === (session.agent ?? 'claude'))?.name
</script>

<div class="page">
  <header>
    <h1>Sessions</h1>
    <p class="muted">Every open session, most urgent first. States and times only, nothing from the conversation.</p>
  </header>

  <section class="card line now" aria-live="polite">
    <span
      class={['orb', { 'lit': status.state !== 'idle' }]}
      style:--c={stateColor(snap, status.state)}
      style:--size="44px"
      aria-hidden="true"
    ></span>
    <div class="grow">
      <div class="headline">
        {#if status.paused}Lamps are paused{:else if status.quiet}Quiet hours: lamps are left alone{:else if status.state === 'idle'}Lamps are left alone{:else}Lamps show: {stateName(status.state)}{/if}
      </div>
      <div class="small muted">
        {#if count === 0}
          No open sessions.
        {:else if status.paused || status.quiet}
          Still watching {count === 1 ? '1 open session' : `${count} open sessions`}.
        {:else}
          Most urgent state across {count === 1 ? '1 open session' : `${count} open sessions`}.
          {#if waitsForUser(status.state) && (status.waiting_seconds ?? 0) >= 60}
            Waiting for you for {ago(status.waiting_seconds!)}{#if status.escalation}, signal at step {status.escalation}
              of {snap.escalation.then_after_minutes ? 2 : 1}{/if}.
          {/if}
        {/if}
      </div>
    </div>
    <button class="btn" disabled={busy} onclick={() => pause(!status.paused)}>
      {status.paused ? 'Resume lamps' : 'Pause lamps'}
    </button>
  </section>

  {#if error}<p class="note bad" role="alert">{error}</p>{/if}
  {#if snap.listen_error}
    <p class="note bad" role="alert">
      SessionGlow cannot receive events: port {snap.port} is in use ({snap.listen_error}). Close the other
      program or change the port in the config file, then restart.
    </p>
  {/if}

  {#if gauges.length}
    <section class="card usage" aria-label="Claude usage">
      {#each gauges as { name, gauge } (name)}
        <div class="gauge">
          <span class="line">
            <span class="grow">Claude usage, {name}</span>
            <span class="n">{gauge!.percent} %</span>
          </span>
          <span
            class={['meter', { high: gauge!.percent >= 80 }]}
            role="meter"
            aria-label="Claude usage, {name}"
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow={gauge!.percent}><span style:width="{gauge!.percent}%"></span></span
          >
          <span class="small muted">
            {#if gauge!.percent >= 80}Nearly used up, starts{:else}Starts{/if} over at {resets(gauge!.resets_at)}
          </span>
        </div>
      {/each}
      {#if status.usage!.seconds_ago >= 600}
        <p class="small muted">As of {ago(status.usage!.seconds_ago)} ago, from the last active session.</p>
      {/if}
    </section>
  {/if}

  {#if snap.usage && !gauges.length}
    <section class="card" aria-label="Claude usage">
      <div class="strong">Claude usage: no figures yet</div>
      <p class="small muted">
        They come with Claude's next answer in a session started after you switched this on. In a session that was
        already open, type <code>/reload-plugins</code> once.
      </p>
    </section>
  {/if}

  {#if counts.length > 1}
    <ul class="counts" aria-label="Sessions by state">
      {#each counts as c (c.state)}
        <li>
          <span class={['orb', { 'lit': c.state !== 'idle' }]} style:--c={stateColor(snap, c.state)} aria-hidden="true"></span>
          <span class="n">{c.n}</span>
          {stateName(c.state).toLowerCase()}
        </li>
      {/each}
    </ul>
  {/if}

  {#snippet card(session: Session, title: string, grouped: boolean)}
    <section class={['session', grouped ? 'member' : 'card']} style:--c={stateColor(snap, session.state)}>
      <div class="line">
        <span class={['orb', { 'lit': session.state !== 'idle' }]} style:--size="16px" aria-hidden="true"></span>
        {#if grouped}<h3 class="project">{title}</h3>{:else}<h2 class="project">{title}</h2>{/if}
        <span class="small muted">
          {agentName(session)}{#if session.context !== undefined}, context {session.context} % full{/if}
        </span>
        <span class="state">{stateName(session.state)}</span>
        <span class="small muted age">
          {ago(session.seconds)}{#if session.state === 'done' && snap.done_until_seen && session.seconds > snap.states.done.hold_seconds}, not seen yet{/if}
        </span>
      </div>

      <div class="track" role="img" aria-label={summary(session)}>
        <!-- The part of the window before the session was first seen stays empty. -->
        <span class="gap" style:flex-grow={WINDOW - bars(session).reduce((sum, bar) => sum + bar.seconds, 0)}></span>
        {#each bars(session) as bar, b (b)}
          <span
            class={['bar', bar.state]}
            style:flex-grow={bar.seconds}
            style:--c={stateColor(snap, bar.state)}
            title="{stateName(bar.state)}, {ago(bar.seconds)}"
          ></span>
        {/each}
      </div>

      {#if session.subagents.length}
        <ul class="subs" aria-label="Subagents of {title}">
          {#each session.subagents as sub, n (n)}
            <li>
              <span class="orb" style:--c={stateColor(snap, sub.state)} aria-hidden="true"></span>
              <span>{sub.name ?? `Subagent ${n + 1}`}</span>
              <span class="state">{stateName(sub.state)}</span>
              <span class="small muted age">{ago(sub.seconds)}</span>
            </li>
          {/each}
        </ul>
      {/if}
    </section>
  {/snippet}

  {#each groups as group (group[0].group)}
    {#if group.length === 1}
      {@render card(group[0], group[0].project, false)}
    {:else}
      <!-- Sessions are sorted, so the first one carries the group's most urgent state. -->
      <details class="card group" open style:--c={stateColor(snap, group[0].state)}>
        <summary class="line">
          <span class={['orb', { 'lit': group[0].state !== 'idle' }]} style:--size="16px" aria-hidden="true"></span>
          <h2 class="project">{group[0].project}</h2>
          <span class="small muted">{group.length} sessions</span>
          <span class="state">{stateName(group[0].state)}</span>
          <span class="chevron" aria-hidden="true"></span>
        </summary>
        {#each group as session, i (i)}
          {@render card(session, session.worktree ?? 'Project folder', true)}
        {/each}
      </details>
    {/if}
  {:else}
    <section class="card">
      <p class="small muted">Start a connected coding agent and it appears here. Connect agents under Connectors.</p>
    </section>
  {/each}

  {#if sessions.length}
    <div class="legend small muted">
      <span class="scale"><span>15 min ago</span><span>now</span></span>
      <ul aria-label="Timeline colours">
        {#each URGENCY as state (state)}
          <li><span class={['swatch', state]} style:--c={stateColor(snap, state)} aria-hidden="true"></span>{stateName(state)}</li>
        {/each}
      </ul>
    </div>
  {/if}
</div>

<style>
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .headline {
    font-size: 20px;
    line-height: 26px;
    font-weight: 600;
  }

  .now {
    gap: 20px;
  }

  .counts {
    display: flex;
    flex-wrap: wrap;
    gap: 8px 24px;
    color: var(--text-2);
  }

  .counts li {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .n {
    font-size: 22px;
    line-height: 28px;
    font-weight: 700;
    color: var(--text);
    font-variant-numeric: tabular-nums;
  }

  .usage {
    display: flex;
    flex-wrap: wrap;
    gap: 16px 32px;
  }

  .usage p {
    flex-basis: 100%;
  }

  .gauge {
    flex: 1 1 220px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .meter {
    height: 8px;
    border-radius: 4px;
    background: var(--raised);
    overflow: hidden;
  }

  .meter span {
    display: block;
    height: 100%;
    border-radius: inherit;
    background: var(--text-2);
    transition: width 400ms ease;
  }

  .meter.high span {
    background: var(--warn);
  }

  /* The state's colour marks the card's edge, like light from the side. */
  .session {
    display: flex;
    flex-direction: column;
    gap: 14px;
    border-left: 3px solid var(--c);
  }

  /* A project with several sessions: they sit under one header that folds. */
  .group {
    padding: 0;
    border-left: 3px solid var(--c);
  }

  summary {
    min-height: 44px;
    padding: 14px 24px;
    cursor: pointer;
    list-style: none;
    border-radius: inherit;
    flex-wrap: nowrap;
  }

  summary > span {
    white-space: nowrap;
  }

  summary::-webkit-details-marker {
    display: none;
  }

  .chevron {
    width: 8px;
    height: 8px;
    margin: 0 4px 0 12px;
    border: solid var(--muted);
    border-width: 0 2px 2px 0;
    transform: rotate(-45deg);
  }

  [open] > summary .chevron {
    transform: rotate(45deg);
  }

  .member {
    margin: 0 24px 0 31px;
    padding: 14px 0 18px;
    border-left: 0;
    border-top: 1px solid var(--line);
  }

  .project {
    margin: 0;
    font-size: 16px;
    font-weight: 600;
  }

  .state {
    margin-left: auto;
    font-weight: 600;
  }

  .age {
    min-width: 56px;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }

  .track {
    display: flex;
    gap: 2px;
    height: 14px;
    border-radius: 7px;
    overflow: hidden;
    background: var(--ground);
  }

  .gap {
    flex: 0 0 0;
  }

  .bar,
  .swatch {
    background: var(--c);
  }

  .bar {
    flex: 0 0 0;
    min-width: 2px;
  }

  /* Idle and finished are quiet stretches, not events. */
  .bar.idle,
  .swatch.idle {
    background: var(--line-strong);
  }

  .bar.done,
  .swatch.done {
    opacity: 0.55;
  }

  /* Thinking and working often share a colour: thinking is the fainter one. */
  .bar.thinking,
  .swatch.thinking {
    opacity: 0.45;
  }

  /* Subagents hang off the session like branches. */
  .subs {
    margin-left: 7px;
    padding-left: 20px;
    border-left: 1px solid var(--line-strong);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .subs li {
    display: flex;
    align-items: center;
    gap: 12px;
    color: var(--text-2);
  }

  .subs .state {
    font-weight: 500;
  }

  .legend {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 0 24px;
  }

  .scale {
    display: flex;
    justify-content: space-between;
  }

  .legend ul {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 20px;
  }

  .legend li {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .swatch {
    width: 14px;
    height: 8px;
    border-radius: 4px;
  }
</style>

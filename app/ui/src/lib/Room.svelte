<script lang="ts">
  import { onMount } from 'svelte'
  import { UP, bulbOf, floorOf, home, join, places, resetPlaces, savePlaces, separate, within, type Place } from './places.svelte'
  import { app } from './store.svelte'
  import { AGENTS, URGENCY, ago, stateColor, stateName, type Session } from './types'

  const snap = $derived(app.snap!)
  const status = $derived(app.status)
  const sessions = $derived(status.sessions)

  // Sessions of one project (a repository with its worktrees) hang together over one spot,
  // and so do projects the user has combined.
  const keyOf = (group: Session[]) => home(group[0].group)
  const groups = $derived(
    [...Map.groupBy(sessions, (s) => home(s.group)).values()].map((g) => [...Map.groupBy(g, (s) => s.group).values()].flat()),
  )
  const names = (group: Session[]) => [...new Map(group.map((s) => [s.group, s.project])).values()]
  const title = (group: Session[]) => names(group).join(' + ')
  /** The session whose state a project shows: its most urgent one. */
  const lead = (group: Session[]) =>
    group.reduce((a, b) => (URGENCY.indexOf(b.state) < URGENCY.indexOf(a.state) ? b : a))

  let selected = $state<string | null>(null)
  const open = $derived(groups.find((g) => keyOf(g) === selected))
  const many = $derived((open?.length ?? 0) > 1)

  // A hidden window draws nothing: stop every animation until it is shown again.
  let asleep = $state(false)
  onMount(() => {
    const sync = () => (asleep = document.hidden)
    sync()
    document.addEventListener('visibilitychange', sync)
    return () => document.removeEventListener('visibilitychange', sync)
  })

  /**
   * Where each lamp hangs, in percent of the room: rows from the front to the
   * back wall, the far rows smaller, narrower and closer to the horizon.
   * A project keeps its place while the number of projects does not change.
   */
  function place(n: number) {
    const rows = n <= 4 ? 1 : n <= 9 ? 2 : n <= 16 ? 3 : 4
    const depth = (r: number) => (rows === 1 ? 0.85 : 1 - r * (rows === 2 ? 0.6 : 1 / (rows - 1)))
    const width = (r: number) => 0.94 * (0.6 + 0.4 * depth(r))
    // Wider rows take more lamps, so the spacing is even throughout.
    const counts: number[] = Array(rows).fill(0)
    for (let i = 0; i < n; i++) {
      let best = 0
      for (let r = 1; r < rows; r++) if (counts[r] / width(r) < counts[best] / width(best)) best = r
      counts[best]++
    }
    return counts.flatMap((k, row) =>
      Array.from({ length: k }, (_, j) => {
        const s = 0.58 + 0.42 * depth(row)
        return { s, x: 50 + ((j + 0.5) / k - 0.5) * width(row) * 100, slot: (width(row) * 100) / k }
      }),
    )
  }

  /** The places the user chose; projects without one take the free places farthest from the others. */
  const chosen = $derived.by(() => {
    const free = place(groups.length)
    const mine = groups.map((g) => places.of[keyOf(g)] as Place | undefined)
    const slot = Math.min(...free.map((f) => f.slot))
    if (!mine.some(Boolean)) return free
    const taken: Place[] = mine.filter((m) => m !== undefined)
    // Depth counts for less than width: it moves a lamp by a sixth of the room at most.
    const apart = (f: Place) => Math.min(...taken.map((t) => Math.hypot(f.x - t.x, (f.s - t.s) * 40)))
    return mine.map((m) => {
      if (m) return { ...within(m), slot }
      const best = free.reduce((a, b) => (apart(b) > apart(a) ? b : a))
      taken.push(best)
      return best
    })
  })

  const spots = $derived(
    chosen.map((c: Place & { slot: number }, i) => ({
      p: { x: c.x, s: c.s, slot: c.slot, up: c.up ?? UP, bulb: bulbOf(c.s, c.up), floor: floorOf(c.s), z: Math.round(1 + ((c.s - 0.4) / 0.6) * 4) },
      group: groups[i],
      key: keyOf(groups[i]),
      top: lead(groups[i]),
    })),
  )

  // Moving a lamp. What was grabbed stays under the pointer: towards the horizon is
  // further back, so a name goes there upwards and a bulb, hanging above it, downwards.
  let room = $state<HTMLElement>()
  let moving = $state<string | null>(null)
  /** The lamp the moving one is held over: dropped there, they hang together. */
  let over = $state<string | null>(null)
  let justMoved = false

  /** From the first move on, every project keeps the place it has now. */
  function hold() {
    for (const { p, key } of spots) places.of[key] ??= { x: p.x, s: p.s }
  }

  function grab(e: PointerEvent, group: string, what: 'name' | 'bulb') {
    if (e.button !== 0) return
    const at = spots.find((spot) => spot.key === group)!.p
    const handle = e.currentTarget as HTMLElement
    const { clientWidth, clientHeight } = room!
    handle.setPointerCapture(e.pointerId)
    moving = over = null // left over if a lamp went away in the middle of a move

    const move = (now: PointerEvent) => {
      const [dx, dy] = [now.clientX - e.clientX, now.clientY - e.clientY]
      if (!moving && Math.hypot(dx, dy) < 5) return // still a click
      if (!moving) hold()
      moving = group
      const x = at.x + (dx / clientWidth) * 100
      const down = (dy / clientHeight) * 100
      const was = places.of[group]
      const here = within(
        what === 'name'
          ? { ...was, x, s: at.s + down / 40 }
          : now.shiftKey
            ? { ...was, up: at.up - down / at.s }
            : { ...was, x, s: at.s - down / UP },
      )
      places.of[group] = here
      over = spots.find(({ key, p }) => key !== group && Math.hypot(p.x - here.x, (p.s - here.s) * 40) < 5)?.key ?? null
    }
    const drop = () => {
      handle.removeEventListener('pointermove', move)
      if (!moving) return
      if (over) {
        // Separated later, it hangs where it came from.
        places.of[group] = { ...places.of[group], x: at.x, s: at.s }
        join(group, over)
      }
      moving = over = null
      savePlaces()
      // The click that ends a drag must not open the details.
      justMoved = true
      setTimeout(() => (justMoved = false))
    }
    handle.addEventListener('pointermove', move)
    handle.addEventListener('lostpointercapture', drop, { once: true })
  }

  function nudge(e: KeyboardEvent, group: string) {
    const step = { ArrowLeft: [-2, 0], ArrowRight: [2, 0], ArrowUp: [0, -2], ArrowDown: [0, 2] }[e.key]
    if (!step) return
    e.preventDefault()
    const at = spots.find((spot) => spot.key === group)!.p
    hold()
    const was = places.of[group]
    places.of[group] = within(
      e.shiftKey ? { ...was, up: at.up - step[1] / at.s } : { ...was, x: at.x + step[0], s: at.s + step[1] / 40 },
    )
    savePlaces()
  }

  function combine(group: string, target: string) {
    hold()
    join(group, target)
    selected = target
  }

  // Within a project the lamps spread around its spot, smaller and at uneven heights.
  const lamps = $derived(
    spots.flatMap(({ p, group, key }) => {
      const k = group.length
      const gap = Math.min((p.slot * 0.8) / k, 5 * p.s)
      return group.map((session, j) => ({
        p,
        key,
        session,
        x: p.x + (j - (k - 1) / 2) * gap,
        s: p.s * (k === 1 ? 1 : Math.max(0.6, 1 - 0.04 * k)),
        bulb: p.bulb + (k === 1 ? 0 : (((j * 2) % 3) - 1) * 5 * p.s),
      }))
    }),
  )

  const agentName = (session: Session) => AGENTS.find((a) => a.key === (session.agent ?? 'claude'))?.name
  const subName = (sub: Session['subagents'][number], n: number) => sub.name ?? `Subagent ${n + 1}`

  /** Everything the room shows about a session, for screen readers. */
  function spoken(group: Session[]): string {
    const top = lead(group)
    const subs = group.reduce((n, s) => n + s.subagents.length, 0)
    return `${title(group)}, ${group.length === 1 ? '' : `${group.length} sessions, `}${stateName(top.state)}, ${ago(top.seconds)}${
      subs ? `, ${subs === 1 ? '1 subagent' : `${subs} subagents`}` : ''
    }`
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && (selected = null)} />

<div class={['room', { asleep }]} bind:this={room}>
  <div class="wall" aria-hidden="true"></div>
  <div class="floor" aria-hidden="true"></div>

  <header>
    <h1>Room</h1>
    <p class="muted">
      {#if status.paused}Your lamps are paused. The sessions keep glowing here.{:else if status.quiet}Quiet hours:
        your lamps are left alone.{:else}Every open session is a lamp.{/if}
    </p>
    {#if sessions.length}
      <details>
        <summary class="small muted">Move lamps</summary>
        <div class="how small">
          <ul>
            <li><strong>Drag</strong> to the side, front or back</li>
            <li><strong>Shift and drag</strong> higher or lower</li>
            <li><strong>Drop on another lamp</strong> to combine them</li>
          </ul>
          {#if Object.keys(places.of).length}<button class="btn" onclick={resetPlaces}>Reset positions</button>{/if}
        </div>
      </details>
    {/if}
  </header>

  {#each lamps as { p, key, session, x, s, bulb }, i (i)}
    <div
      class={['lamp', session.state, { moving: moving === key, over: over === key }]}
      aria-hidden="true"
      style:--c={stateColor(snap, session.state)}
      style:--s={s}
      style:--n={i}
      style:--b="{(bulb / p.floor) * 100}%"
      style:left="{x}%"
      style:height="{p.floor}%"
      style:z-index={p.z}
    >
      <span class="cord"></span>
      <span class="glow">
        <span class="cone">
          <span class="beam"></span>
          <span class="pool"></span>
          <span class="gleam"></span>
          <span class="ring"></span>
          <span class="ring late"></span>
        </span>
        <span class="halo"></span>
      </span>
      <!-- A soft burst each time the state changes, and once when the room opens. -->
      {#key session.state}<span class="bloom"></span>{/key}
      <span class="cap"></span>
      <!-- The keyboard way is on the project's name below. -->
      <span class="bulb" role="presentation" onpointerdown={(e) => grab(e, key, 'bulb')}></span>
      {#each session.subagents as sub, n (n)}
        <span
          class="orbit"
          style:--c={stateColor(snap, sub.state)}
          style:--t="{3.1 + n * 0.9}s"
          style:--d="{-n * 1.7}s"
          style:--rest={(n % 2 ? 1 : -1) * (46 + 18 * Math.floor(n / 2))}
        >
          <span class={['moon', sub.state]}></span>
        </span>
      {/each}
    </div>
  {:else}
    <div class="lamp idle" aria-hidden="true" style:--s="0.92" style:--b="33%" style:left="50%" style:height="62%">
      <span class="cord"></span>
      <span class="cap"></span>
      <span class="bulb"></span>
    </div>
    <p class="empty">
      <strong>The room is dark.</strong>
      Start a connected coding agent and its lamp lights up here. Connect agents under Connectors.
    </p>
  {/each}

  <p id="room-keys" hidden>Arrow keys move it, Shift with up or down sets the height of the lamp.</p>
  {#each spots as { p, group, key, top } (key)}
    <button
      class={['tag', { moving: moving === key, over: over === key }]}
      style:--c={stateColor(snap, top.state)}
      style:left="clamp(80px, {p.x}%, 100% - 80px)"
      style:top="{p.floor}%"
      style:max-width="{p.slot}%"
      title={title(group)}
      aria-label={spoken(group)}
      aria-expanded={selected === key}
      aria-controls="room-detail"
      aria-describedby="room-keys"
      onpointerdown={(e) => grab(e, key, 'name')}
      onkeydown={(e) => nudge(e, key)}
      onclick={() => justMoved || (selected = selected === key ? null : key)}
    >
      <span class="name">{over === key ? 'Combine' : title(group)}</span>
      <span class="what">
        {#if group.length > 1}{group.length} sessions, {stateName(top.state).toLowerCase()}{:else}{stateName(
            top.state,
          )}, {ago(top.seconds)}{/if}
      </span>
    </button>
  {/each}

  <div id="room-detail" class="detail-slot">
    {#if open}
      {#each [lead(open)] as top (selected)}
      <section class="detail" style:--c={stateColor(snap, top.state)} aria-label="Details of {title(open)}">
        <h2>{title(open)}</h2>
        {#if many}
          <p class="state">{open.length} sessions</p>
        {:else}
          <p class="small muted">{agentName(top)}</p>
          <p class="state">{stateName(top.state)}, {ago(top.seconds)}</p>
        {/if}
        {#if many || top.subagents.length}
          <ul aria-label={many ? 'Sessions and their subagents' : 'Subagents'}>
            {#each open as session, k (k)}
              {#if many}
                <li class="member">
                  <span class="orb" style:--c={stateColor(snap, session.state)} aria-hidden="true"></span>
                  <span class="grow">{#if names(open).length > 1}{session.project}{session.worktree ? `, ${session.worktree}` : ''}{:else}{session.worktree ??
                      'Project folder'}{/if}</span>
                  <span>{stateName(session.state)}</span>
                  <span class="small muted">{ago(session.seconds)}</span>
                </li>
              {/if}
              {#each session.subagents as sub, n (n)}
                <li class={{ sub: many }}>
                  <span class="orb" style:--c={stateColor(snap, sub.state)} aria-hidden="true"></span>
                  <span class="grow">{subName(sub, n)}</span>
                  <span>{stateName(sub.state)}</span>
                  <span class="small muted">{ago(sub.seconds)}</span>
                </li>
              {/each}
            {/each}
          </ul>
        {:else}
          <p class="small muted">No subagents running.</p>
        {/if}
        {#if groups.length > 1}
          <select aria-label="Combine {title(open)} with another lamp" value="" onchange={(e) => combine(selected!, e.currentTarget.value)}>
            <option value="" disabled>Combine with…</option>
            {#each spots.filter((spot) => spot.key !== selected) as spot (spot.key)}
              <option value={spot.key}>{title(spot.group)}</option>
            {/each}
          </select>
        {/if}
        <div class="line">
          {#if names(open).length > 1}<button class="btn" onclick={() => separate(selected!)}>Separate</button>{/if}
          <button class="btn" onclick={() => (selected = null)}>Close</button>
        </div>
      </section>
      {/each}
    {/if}
  </div>
</div>

<style>
  /* Registered so a lamp fades from one state's colour to the next. */
  @property --c {
    syntax: '<color>';
    inherits: true;
    initial-value: transparent;
  }

  /* The room fills the whole content area: it undoes the padding of <main>. */
  .room {
    position: relative;
    margin: -32px;
    height: 100vh;
    min-height: 540px;
    overflow: hidden;
    background: #0a0b0e;
    container-type: size;
    /* One unit of lamp size: lamps grow with the room. */
    --u: clamp(0.8px, 0.1cqw, 1.5px);
  }

  .room.asleep *,
  .room.asleep *::before {
    animation-play-state: paused !important;
  }

  /* The far end of the room. The colour the real lamps show washes up the back wall. */
  .wall {
    position: absolute;
    inset: 0 0 42% 0;
    background:
      radial-gradient(90% 100% at 50% 100%, color-mix(in srgb, var(--glow) 26%, transparent), transparent 72%),
      linear-gradient(#0a0b0e, #14161c);
  }

  .floor {
    position: absolute;
    inset: 58% 0 0 0;
    border-top: 1px solid color-mix(in srgb, var(--glow) 40%, #232831);
    background:
      radial-gradient(70% 60% at 50% 0%, color-mix(in srgb, var(--glow) 20%, transparent), transparent 75%),
      linear-gradient(#12141a, #08090b 80%);
  }

  /* Floorboards running to a vanishing point just above the horizon. */
  .floor::before {
    content: '';
    position: absolute;
    inset: 0;
    background: repeating-conic-gradient(
      from 90deg at 50% -18%,
      rgb(255 255 255 / 0.07) 0 0.14deg,
      transparent 0.14deg 4deg
    );
    mask-image: linear-gradient(transparent, #000 60%);
  }

  /* Darkness in the corners, in front of the lamps and behind the text. */
  .room::after {
    content: '';
    position: absolute;
    inset: 0;
    z-index: 6;
    pointer-events: none;
    background: radial-gradient(75% 85% at 50% 48%, transparent 55%, rgb(0 0 0 / 0.6));
  }

  header {
    pointer-events: none; /* a lamp behind the text can still be grabbed */
    position: absolute;
    z-index: 7;
    top: 28px;
    left: 32px;
    max-width: min(38ch, 46%);
    display: flex;
    flex-direction: column;
    gap: 4px;
    text-shadow: 0 1px 8px #000;
  }

  /* Only as wide as its text, so it covers no lamp. */
  header details {
    pointer-events: auto;
    align-self: flex-start;
  }

  header summary {
    display: flex;
    align-items: center;
    width: fit-content;
    min-height: 44px;
    margin-top: -8px;
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 3px;
  }

  header summary:hover,
  header details[open] summary {
    color: var(--text);
  }

  .how {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 12px;
    padding: 12px 16px;
    border: 1px solid var(--line);
    border-radius: 12px;
    background: #14161cf2;
    color: var(--text-2);
    text-shadow: none;
  }

  .how ul {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .how strong {
    font-weight: 600;
    color: var(--text);
  }

  /* A lamp is a line from the ceiling down to its spot on the floor; everything
     hangs off that line. --b is how far down the bulb sits, --s the size. */
  .lamp {
    position: absolute;
    top: 0;
    width: 0;
    --k: calc(var(--s) * var(--u));
    transform-origin: 50% 0;
    transition:
      --c 900ms ease,
      left 600ms ease,
      height 600ms ease;
    animation: sway calc(7s + var(--n, 0) * 0.83s) ease-in-out calc(var(--n, 0) * -1.9s) infinite alternate;
  }

  /* Light is no handle: only the bulb can be grabbed. */
  .lamp span {
    position: absolute;
    display: block;
    pointer-events: none;
  }

  .lamp .bulb,
  .tag {
    pointer-events: auto;
    cursor: grab;
    touch-action: none;
    user-select: none;
  }

  /* A far bulb is small: a wider area takes the pointer. */
  .bulb::after {
    content: '';
    position: absolute;
    inset: 50%;
    width: max(44px, 100%);
    height: max(44px, 100%);
    translate: -50% -50%;
    border-radius: 50%;
  }

  .moving {
    transition: none !important;
  }

  /* Held over another lamp: that one shows it would take it in. */
  .tag.over {
    border-color: var(--text);
    background: rgb(0 0 0 / 0.6);
  }

  .lamp.over .cap {
    background: var(--text);
  }

  .lamp.moving .bulb,
  .tag.moving {
    cursor: grabbing;
  }

  .cord {
    top: 0;
    left: -0.5px;
    width: 1px;
    height: var(--b);
    background: linear-gradient(transparent, #454c5b);
  }

  .cap {
    top: calc(var(--b) - var(--k) * 24);
    left: calc(var(--k) * -7);
    width: calc(var(--k) * 14);
    height: calc(var(--k) * 14);
    border-radius: 3px 3px 0 0;
    background: linear-gradient(90deg, #1b1e25, #3a404c 45%, #15171c);
  }

  .bulb {
    top: var(--b);
    left: 0;
    width: calc(var(--k) * 28);
    height: calc(var(--k) * 28);
    translate: -50% -50%;
    border-radius: 50%;
    background: radial-gradient(circle at 50% 42%, #fff 0 22%, color-mix(in srgb, var(--c) 60%, #fff) 48%, var(--c));
    box-shadow:
      0 0 calc(var(--k) * 14) var(--c),
      0 0 calc(var(--k) * 44) color-mix(in srgb, var(--c) 60%, transparent);
  }

  /* All the light a lamp gives off; its opacity is what breathes and pulses. */
  .glow {
    inset: 0;
    animation-delay: calc(var(--n, 0) * -0.7s);
  }

  .halo {
    top: var(--b);
    left: 0;
    width: calc(var(--k) * 420);
    height: calc(var(--k) * 420);
    translate: -50% -50%;
    border-radius: 50%;
    background: radial-gradient(
      closest-side,
      color-mix(in srgb, var(--c) 55%, transparent),
      color-mix(in srgb, var(--c) 16%, transparent) 42%,
      transparent
    );
  }

  /* The cone from the bulb down to the floor; its width follows its height. */
  .cone {
    top: var(--b);
    bottom: 0;
    left: 0;
    aspect-ratio: 0.5;
    translate: -50% 0;
  }

  .beam {
    inset: 0;
    background: conic-gradient(
      from 166deg at 50% 0%,
      transparent 0deg,
      color-mix(in srgb, var(--c) 24%, transparent) 14deg,
      transparent 28deg
    );
    mask-image: linear-gradient(#000, rgb(0 0 0 / 0.45));
  }

  .pool,
  .ring {
    left: -35%;
    right: -35%;
    bottom: 0;
    aspect-ratio: 4;
    translate: 0 50%;
    border-radius: 50%;
  }

  .pool {
    background: radial-gradient(
      closest-side,
      color-mix(in srgb, var(--c) 78%, transparent),
      color-mix(in srgb, var(--c) 26%, transparent) 55%,
      transparent
    );
  }

  /* The floor is polished: the bulb shows in it as a streak towards the viewer. */
  .gleam {
    left: 50%;
    top: 100%;
    width: calc(var(--k) * 40);
    height: calc(var(--k) * 190);
    translate: -50% -18%;
    border-radius: 50%;
    background: radial-gradient(closest-side, color-mix(in srgb, var(--c) 60%, transparent), transparent);
  }

  .ring {
    display: none;
    border: 1.5px solid var(--c);
    opacity: 0;
  }

  .bloom {
    top: var(--b);
    left: 0;
    width: calc(var(--k) * 420);
    height: calc(var(--k) * 420);
    translate: -50% -50%;
    border-radius: 50%;
    background: radial-gradient(closest-side, color-mix(in srgb, var(--c) 70%, #fff), transparent);
    opacity: 0;
    animation: bloom 1100ms ease-out calc(var(--n, 0) * 90ms) both;
  }

  /* Thinking breathes, working pulses, needs input flares and sends rings across
     the floor, an error flickers, finished holds still, idle is an ember. */
  .thinking .glow {
    opacity: 0.8;
    --low: 0.42;
    animation: breathe 4.6s ease-in-out infinite alternate;
  }

  .working .glow {
    --low: 0.55;
    animation: breathe 1.1s ease-in-out infinite alternate;
  }

  /* Compacting breathes slowly, a waiting plan pulses, a limit holds still. */
  .compacting .glow {
    --low: 0.3;
    animation: breathe 3.2s ease-in-out infinite alternate;
  }

  .plan_ready .glow {
    --low: 0.35;
    animation: breathe 0.8s ease-in-out infinite alternate;
  }

  .rate_limited .glow {
    opacity: 0.9;
  }

  .needs_input .glow {
    animation: flare 1.5s ease-in-out infinite;
  }

  .needs_input .halo {
    scale: 1.45;
  }

  .plan_ready .ring,
  .needs_input .ring {
    display: block;
    animation: ring 2.4s ease-out infinite;
  }

  .plan_ready .ring.late,
  .needs_input .ring.late {
    animation-delay: -1.2s;
  }

  .error .glow {
    animation: flicker 2.7s linear infinite;
  }

  .done .glow {
    opacity: 0.9;
  }

  .idle .glow {
    opacity: 0.14;
  }

  .idle .beam {
    display: none;
  }

  .idle .bulb {
    background: radial-gradient(circle at 50% 42%, #8c93a1, #3c414c 70%);
    box-shadow: 0 0 calc(var(--k) * 10) rgb(140 147 161 / 0.35);
  }

  /* Subagents circle their session's bulb: one element swings sideways, the one
     inside it up and down, half a beat apart. */
  .orbit {
    top: var(--b);
    left: 0;
    translate: calc(var(--k) * var(--rest)) calc(var(--k) * -6);
    animation: orbit-x var(--t) ease-in-out var(--d) infinite alternate;
  }

  .moon {
    width: calc(var(--k) * 10);
    height: calc(var(--k) * 10);
    margin: calc(var(--k) * -5);
    border-radius: 50%;
    background: color-mix(in srgb, var(--c) 55%, #fff);
    box-shadow: 0 0 calc(var(--k) * 12) var(--c);
    animation: orbit-y var(--t) ease-in-out calc(var(--d) - var(--t) / 2) infinite alternate;
  }

  .moon.idle {
    background: #6b7280;
    box-shadow: none;
  }

  /* The session's name and state, written into its pool of light. */
  .tag {
    position: absolute;
    z-index: 7;
    translate: -50% -50%;
    min-height: 44px;
    padding: 4px 6px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    border: 1px solid transparent;
    border-radius: 12px;
    background: none;
    text-shadow:
      0 1px 2px #000,
      0 0 10px #000;
    transition:
      left 600ms ease,
      top 600ms ease;
  }

  .tag:hover {
    background: rgb(0 0 0 / 0.35);
  }

  .tag[aria-expanded='true'] {
    background: rgb(0 0 0 / 0.5);
    border-color: color-mix(in srgb, var(--c) 70%, transparent);
  }

  /* A long project name is cut; the state never is, it wraps instead. */
  .name {
    max-width: 100%;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    font-weight: 600;
  }

  .what {
    text-wrap: balance;
    font-size: 13px;
    line-height: 18px;
    color: var(--text-2);
  }

  .empty {
    position: absolute;
    z-index: 7;
    top: 70%;
    left: 50%;
    translate: -50% 0;
    width: min(44ch, 80%);
    text-align: center;
    color: var(--text-2);
  }

  .empty strong {
    display: block;
    margin-bottom: 4px;
    font-size: 20px;
    line-height: 26px;
    color: var(--text);
  }

  .detail-slot {
    position: absolute;
    z-index: 8;
    top: 28px;
    right: 32px;
    width: min(300px, 44%);
  }

  .detail {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 16px 20px;
    border-radius: var(--radius);
    border: 1px solid color-mix(in srgb, var(--c) 45%, var(--line));
    background: #14161cf2;
    box-shadow: 0 0 60px color-mix(in srgb, var(--c) 18%, transparent);
    animation: arrive 180ms ease-out;
    max-height: calc(100cqh - 56px);
    overflow-y: auto;
  }

  .detail h2 {
    font-size: 18px;
    line-height: 24px;
    overflow-wrap: anywhere;
  }

  .detail .state {
    font-weight: 600;
  }

  .detail ul {
    margin: 4px 0;
    padding: 8px 0 0;
    list-style: none;
    border-top: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .detail li {
    display: flex;
    align-items: center;
    gap: 10px;
    color: var(--text-2);
  }

  .detail li.member {
    color: var(--text);
  }

  .detail li.sub {
    padding-left: 20px;
  }

  .detail .grow {
    flex: 1;
    overflow-wrap: anywhere;
  }


  .detail select {
    min-height: 44px;
    padding: 0 12px;
    border: 1px solid var(--line-strong);
    border-radius: 10px;
    background: var(--raised);
    color: var(--text);
    font: inherit;
  }

  @keyframes sway {
    from {
      rotate: -0.7deg;
    }
    to {
      rotate: 0.7deg;
    }
  }

  @keyframes breathe {
    from {
      opacity: var(--low);
    }
    to {
      opacity: 1;
    }
  }

  @keyframes flare {
    0%,
    44%,
    100% {
      opacity: 1;
    }
    10% {
      opacity: 0.4;
    }
    22% {
      opacity: 1;
    }
    32% {
      opacity: 0.55;
    }
  }

  @keyframes flicker {
    0%,
    7%,
    11%,
    31%,
    38%,
    69%,
    73%,
    100% {
      opacity: 1;
    }
    9% {
      opacity: 0.35;
    }
    34% {
      opacity: 0.25;
    }
    36% {
      opacity: 0.8;
    }
    71% {
      opacity: 0.5;
    }
  }

  @keyframes ring {
    from {
      scale: 0.2;
      opacity: 0.9;
    }
    to {
      scale: 1;
      opacity: 0;
    }
  }

  @keyframes bloom {
    from {
      scale: 0.3;
      opacity: 0.95;
    }
    to {
      scale: 1.9;
      opacity: 0;
    }
  }

  @keyframes orbit-x {
    from {
      translate: calc(var(--k) * -56) 0;
    }
    to {
      translate: calc(var(--k) * 56) 0;
    }
  }

  @keyframes orbit-y {
    from {
      translate: 0 calc(var(--k) * -18);
    }
    to {
      translate: 0 calc(var(--k) * 18);
    }
  }

  @keyframes arrive {
    from {
      opacity: 0;
      translate: 0 -6px;
    }
  }

  /* Standing still, a lamp that needs input keeps two rings on the floor. */
  @media (prefers-reduced-motion: reduce) {
    .plan_ready .ring,
    .needs_input .ring {
      opacity: 0.7;
      scale: 0.75;
    }

    .plan_ready .ring.late,
    .needs_input .ring.late {
      scale: 0.45;
    }
  }

  @media (max-width: 760px) {
    .room {
      margin: -20px -16px;
      height: 640px;
    }
  }
</style>

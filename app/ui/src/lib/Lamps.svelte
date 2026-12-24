<script lang="ts">
  import { onMount, tick, type Component } from 'svelte'
  import { call, message } from './api'
  import { app } from './store.svelte'
  import Govee from './lamps/Govee.svelte'
  import HomeAssistant from './lamps/HomeAssistant.svelte'
  import Hue from './lamps/Hue.svelte'
  import Ikea from './lamps/Ikea.svelte'
  import Lifx from './lamps/Lifx.svelte'
  import Nanoleaf from './lamps/Nanoleaf.svelte'
  import Screen from './lamps/Screen.svelte'
  import Projects from './lamps/Projects.svelte'
  import { connected, lamps, load, loadAll, rows, type Row, type SystemKey } from './lamps/store.svelte'
  import Wled from './lamps/Wled.svelte'
  import type { QuietHours } from './types'

  const SYSTEMS: { key: SystemKey; name: string; what: string; setup: Component }[] = [
    { key: 'hue', name: 'Hue', what: 'Philips Hue lamps, through the Hue Bridge', setup: Hue },
    { key: 'ha', name: 'Home Assistant', what: 'Every lamp your own Home Assistant controls', setup: HomeAssistant },
    { key: 'wled', name: 'WLED', what: 'LED strips and panels that run WLED', setup: Wled },
    { key: 'ikea', name: 'IKEA', what: 'IKEA lamps, through the Dirigera hub', setup: Ikea },
    { key: 'lifx', name: 'LIFX', what: 'LIFX bulbs, directly over your network', setup: Lifx },
    { key: 'govee', name: 'Govee', what: 'Govee lamps that support LAN Control', setup: Govee },
    { key: 'nanoleaf', name: 'Nanoleaf', what: 'Light Panels, Canvas, Shapes, Elements and Lines', setup: Nanoleaf },
  ]

  let tab = $state<'all' | 'add' | SystemKey>('all')
  /** The system being set up under "Add lamps". */
  let adding = $state<SystemKey | null>(null)

  const mine = $derived(SYSTEMS.filter((s) => connected(s.key)))
  const others = $derived(SYSTEMS.filter((s) => !connected(s.key)))
  const tabs = $derived([
    { key: 'all' as const, name: 'All lamps' },
    ...mine,
    ...(others.length || tab === 'add' ? [{ key: 'add' as const, name: '+ Add lamps' }] : []),
  ])
  // One place for the setup, so it keeps its search results when "Add lamps" turns into the system's own tab.
  const open = $derived(SYSTEMS.find((s) => s.key === (tab === 'add' ? adding : tab)))
  const Setup = $derived(open?.setup)
  const list = $derived(mine.flatMap((s) => rows(s.key).map((row) => ({ ...row, system: s.name, key: `${s.key}-${row.id}` }))))
  const agg = $derived(app.snap!.aggregation)
  /** The folder name of the project a lamp is reserved for. */
  const projectOf = (row: Row) => {
    const project = agg.mode === 'per-project' && row.follows && agg.projects.find((p) => p.lights.includes(row.id))
    return project ? project.path.split(/[\\/]/).filter(Boolean).at(-1) : undefined
  }
  const failed = $derived(mine.filter((s) => lamps.errors[s.key]))
  const loading = $derived(SYSTEMS.some((s) => lamps.loading[s.key]))

  onMount(loadAll)

  const focusTab = () => tick().then(() => document.getElementById(`tab-${tab}`)?.focus())

  $effect(() => {
    if (tab === 'add' && adding && connected(adding)) {
      tab = adding
      adding = null
    } else if (tab !== 'all' && tab !== 'add' && !connected(tab)) {
      tab = 'all' // disconnected: its tab is gone
      focusTab()
    }
  })

  function show(key: typeof tab) {
    tab = key
    adding = null
  }

  function onKey(e: KeyboardEvent) {
    const at = tabs.findIndex((t) => t.key === tab)
    const to = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: -1 }[e.key]
    if (to === undefined) return
    e.preventDefault()
    show(tabs.at(to % tabs.length)!.key)
    focusTab()
  }

  let identifying = $state('')
  let identifyError = $state('')
  async function identify(row: Row) {
    identifying = row.id
    identifyError = ''
    await call(row.identify!, { id: row.id }).catch((e) => (identifyError = message(e)))
    setTimeout(() => (identifying = ''), 1500)
  }

  // Rules for all lamps.
  const hue = $derived(app.snap!.hue)
  const quiet = $derived(app.snap!.quiet_hours)
  let rulesError = $state('')
  const saved = (done: Promise<unknown>) => done.then(() => (rulesError = ''), (e) => (rulesError = message(e)))

  let saving: ReturnType<typeof setTimeout> | undefined
  function setOption(change: { max_brightness?: number; leave_off_lamps_off?: boolean; glow_on_change?: boolean }) {
    Object.assign(hue, change)
    const { max_brightness, leave_off_lamps_off, glow_on_change } = hue
    const options = { max_brightness, leave_off_lamps_off, glow_on_change }
    clearTimeout(saving)
    saving = setTimeout(() => saved(call('set_hue_options', { options })), 250)
  }

  function setQuiet(change: Partial<QuietHours>) {
    Object.assign(quiet, change)
    if (quiet.start && quiet.end) saved(call('set_quiet_hours', { quiet: $state.snapshot(quiet) }))
  }
</script>

<div class="page">
  <header>
    <h1>Lamps</h1>
    <p class="muted">Tick the lamps that follow your sessions. Everything else is left alone.</p>
  </header>

  <div class="tabs" role="tablist" aria-label="Lamp systems">
    {#each tabs as t (t.key)}
      <button
        id="tab-{t.key}"
        role="tab"
        aria-selected={tab === t.key}
        aria-controls="lamp-panel"
        tabindex={tab === t.key ? 0 : -1}
        onclick={() => show(t.key)}
        onkeydown={onKey}>{t.name}</button
      >
    {/each}
  </div>

  <div id="lamp-panel" class="panel" role="tabpanel" aria-labelledby="tab-{tab}">
    {#if tab === 'all'}
      <section class="card" aria-label="All lamps">
        {#each list as row (row.key)}
          <div class="lamp">
            <input
              id={row.key}
              type="checkbox"
              disabled={!row.usable}
              checked={row.follows}
              onchange={(e) => row.toggle(e.currentTarget.checked)}
            />
            <label class={{ dim: !row.usable }} for={row.key}>
              <span class="name">{row.name}</span>
              <span class={['small', row.problem ? 'problem' : 'muted']}>{row.problem ?? row.detail}</span>
            </label>
            {#if projectOf(row)}<span class="project small">Only {projectOf(row)}</span>{/if}
            <span class="system small">{row.system}</span>
            {#if row.identify}
              <button class="btn" disabled={identifying === row.id} aria-label="Identify {row.name}" onclick={() => identify(row)}>
                {identifying === row.id ? 'Blinking…' : 'Identify'}
              </button>
            {/if}
          </div>
        {/each}
        {#if loading && !list.length}
          <p class="muted">Loading lamps…</p>
        {:else if !mine.length}
          <div class="line">
            <div class="grow">
              <div class="strong">No lamps connected yet</div>
              <div class="small muted">Hue, Home Assistant, WLED, IKEA, LIFX, Govee and Nanoleaf work.</div>
            </div>
            <button class="btn primary" onclick={() => (show('add'), focusTab())}>Add lamps</button>
          </div>
        {:else if !list.length && !failed.length}
          <p class="muted">Your connected systems list no lamps.</p>
        {/if}
      </section>
      {#each failed as system (system.key)}
        <p class="note bad" role="alert">
          {system.name}: {lamps.errors[system.key]}
          <button class="btn retry" onclick={() => load(system.key)}>Try again</button>
        </p>
      {/each}
      {#if identifyError}<p class="note bad" role="alert">{identifyError}</p>{/if}

      {#if mine.length}<Projects choices={list.filter((row) => row.follows)} />{/if}

      <Screen />

      <section class="card stack">
        <h2 class="label">For all lamps</h2>
        <div class="line cap">
          <label for="cap">Maximum brightness: {hue.max_brightness} %</label>
          <input id="cap" type="range" min="1" max="100" value={hue.max_brightness} oninput={(e) => setOption({ max_brightness: Number(e.currentTarget.value) })} />
        </div>
        <div class="option">
          <input id="glow" type="checkbox" checked={hue.glow_on_change} aria-describedby="glow-hint" onchange={(e) => setOption({ glow_on_change: e.currentTarget.checked })} />
          <label for="glow">
            Glow up when a session changes, as in the Room
            <span id="glow-hint" class="small muted hint">In the colour of its new state. Hue, IKEA and Home Assistant lamps.</span>
          </label>
        </div>
        <div class="option">
          <input id="leave-off" type="checkbox" checked={hue.leave_off_lamps_off} onchange={(e) => setOption({ leave_off_lamps_off: e.currentTarget.checked })} />
          <label for="leave-off">Leave lamps that are switched off alone</label>
        </div>
        <div class="option">
          <input id="quiet" type="checkbox" checked={quiet.enabled} onchange={(e) => setQuiet({ enabled: e.currentTarget.checked })} />
          <label for="quiet">Leave lamps and screen alone during quiet hours</label>
        </div>
        {#if quiet.enabled}
          <div class="line hours">
            <label for="quiet-start">From</label>
            <input id="quiet-start" type="time" value={quiet.start} onchange={(e) => setQuiet({ start: e.currentTarget.value })} />
            <label for="quiet-end">to</label>
            <input id="quiet-end" type="time" value={quiet.end} onchange={(e) => setQuiet({ end: e.currentTarget.value })} />
          </div>
        {/if}
        {#if rulesError}<p class="note bad" role="alert">{rulesError}</p>{/if}
      </section>
    {:else if tab === 'add' && !adding}
      <section class="card stack" aria-label="Add lamps">
        {#each others as system (system.key)}
          <div class="line">
            <div class="grow">
              <div class="strong">{system.name}</div>
              <div class="small muted">{system.what}</div>
            </div>
            <button class="btn" aria-label="Connect {system.name}" onclick={() => ((adding = system.key), focusTab())}>Connect</button>
          </div>
        {:else}
          <p class="muted">Every system is connected.</p>
        {/each}
      </section>
    {/if}

    {#if tab === 'add' && adding}
      <div><button class="btn" onclick={() => ((adding = null), focusTab())}>Back to the list</button></div>
    {/if}
    {#if Setup}<Setup />{/if}
    {#if open && tab !== 'add'}
      {@render count(rows(open.key).length, open.name)}
    {/if}
  </div>
</div>

{#snippet count(n: number, name: string)}
  {#if n}
    <p class="small muted">{n === 1 ? `1 lamp from ${name} is` : `${n} lamps from ${name} are`} listed under All lamps.</p>
  {/if}
{/snippet}

<style>
  .tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 20px;
    border-bottom: 1px solid var(--line);
  }

  .tabs button {
    min-height: 44px;
    padding: 0 4px;
    margin-bottom: -1px;
    border: 0;
    border-bottom: 2px solid transparent;
    background: none;
    color: var(--muted);
  }

  .tabs button:hover {
    color: var(--text);
  }

  .tabs button[aria-selected='true'] {
    border-bottom-color: var(--text);
    color: var(--text);
    font-weight: 600;
  }

  .panel {
    display: flex;
    flex-direction: column;
    gap: 24px;
  }

  .lamp {
    display: flex;
    align-items: center;
    gap: 12px;
    min-height: 56px;
    padding: 4px 0;
    margin-left: -12px;
  }

  .lamp input {
    margin-right: 0;
  }

  .lamp label {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    overflow-wrap: anywhere;
  }

  .lamp label.dim .name {
    color: #8d95a3;
  }

  .name {
    font-weight: 500;
  }

  .problem {
    color: var(--warn);
  }

  .system {
    flex: none;
    padding: 2px 10px;
    border: 1px solid var(--line-strong);
    border-radius: 12px;
    color: var(--text-2);
  }

  .project {
    color: var(--text-2);
    overflow-wrap: anywhere;
  }

  .cap label {
    flex: 0 0 220px;
  }

  .cap input {
    flex: 1 1 240px;
    width: auto;
  }

  .hours input {
    width: auto;
  }

  .retry {
    margin-left: 12px;
    min-height: 32px;
  }

  .hint {
    display: block;
  }
</style>

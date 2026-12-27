<script lang="ts">
  import { onMount } from 'svelte'
  import { call, message } from './api'
  import { app, reload } from './store.svelte'
  import { EFFECTS, SOUNDS, STATES, waitsForUser, type Escalation, type Sound, type StateName, type StateSettings } from './types'

  const snap = $derived(app.snap!)
  // Lamps may have been added or unticked since the last reload.
  onMount(reload)

  const swatches = [
    ['#ff3b30', 'Red'],
    ['#ff9500', 'Orange'],
    ['#ffd60a', 'Yellow'],
    ['#30d158', 'Green'],
    ['#40c8e0', 'Cyan'],
    ['#2f7bff', 'Blue'],
    ['#a259ff', 'Purple'],
    ['#ff5fa2', 'Pink'],
    ['#ffffff', 'White'],
  ]
  const speeds = [
    ['slow', 'Slow'],
    ['medium', 'Medium'],
    ['fast', 'Fast'],
  ] as const
  const fades = [
    [0, 'None'],
    [400, 'Soft'],
    [1200, 'Slow'],
  ] as const

  let selected = $state<StateName>('needs_input')
  let error = $state('')
  let previewing = $state(false)

  const meta = $derived(STATES.find((s) => s.key === selected)!)
  const cur = $derived(snap.states[selected])
  const shown = $derived(cur.color === 'keep' ? '#e8eaee' : cur.color)
  const custom = $derived(cur.color !== 'keep' && !swatches.some(([hex]) => hex === cur.color))
  const timed = $derived(cur.effect === 'pulse' || cur.effect === 'blink')
  // Same timings as the lamps (crates/core/src/hue/sink.rs).
  const animation = $derived.by(() => {
    const period = { pulse: { slow: 4, medium: 2.5, fast: 1.5 }, blink: { slow: 2, medium: 1.2, fast: 0.8 } }
    if (!cur.enabled) return 'none'
    if (cur.effect === 'pulse') return `sg-pulse ${period.pulse[cur.speed]}s ease-in-out infinite`
    if (cur.effect === 'blink') return `sg-blink ${period.blink[cur.speed]}s linear infinite`
    if (cur.effect === 'flash_once') return 'sg-blink 0.5s linear 2'
    return 'none'
  })

  let saving: ReturnType<typeof setTimeout> | undefined

  // Changes apply at once in the window and reach the lamps a moment later,
  // so dragging a slider does not flood the bridge.
  function patch(change: Partial<StateSettings>) {
    Object.assign(snap.states[selected], change)
    const name = selected
    const settings = { ...snap.states[name] }
    clearTimeout(saving)
    saving = setTimeout(async () => {
      try {
        await call('set_state', { name, settings })
        error = ''
      } catch (e) {
        error = message(e)
      }
    }, 250)
  }

  async function reset() {
    clearTimeout(saving)
    await call('reset_state', { name: selected })
    await reload()
  }

  async function preview() {
    previewing = true
    try {
      await call('preview', { name: selected })
      error = ''
    } catch (e) {
      error = message(e)
    }
    setTimeout(() => (previewing = false), 4000)
  }

  // Choosing a sound plays it. "Own file" asks for the file the first time.
  async function chooseSound(sound: Sound) {
    if (sound === 'own' && !cur.sound_file) return pickSound()
    patch({ sound })
    await save('play_sound', { name: selected, sound, file: cur.sound_file })
  }

  async function pickSound() {
    const name = selected
    try {
      const file = await call<string | null>('pick_sound', { name })
      if (!file) return
      selected = name // the copy belongs to this state
      patch({ sound: 'own', sound_file: file })
      try {
        await call('play_sound', { name, sound: 'own', file })
        error = ''
      } catch (e) {
        patch({ sound: 'none', sound_file: null })
        error = message(e)
      }
    } catch (e) {
      error = message(e)
    }
  }

  async function save(cmd: string, args: Record<string, unknown>) {
    try {
      await call(cmd, args)
      error = ''
    } catch (e) {
      error = message(e)
    }
  }

  // Sliders change the window while dragged (oninput) and save on release (onchange).
  const saveEscalation = (change: Partial<Escalation> = {}) => {
    Object.assign(snap.escalation, change)
    return save('set_escalation', { escalation: { ...snap.escalation } })
  }

  const saveUntilSeen = (enabled = snap.done_until_seen) => {
    snap.done_until_seen = enabled
    return save('set_done_until_seen', { enabled, limitMinutes: snap.done_limit_minutes })
  }

  const esc = $derived(snap.escalation)
  const minutes = (n: number) => (n === 1 ? '1 minute' : `${n} minutes`)

  function effectName(s: StateSettings) {
    return s.enabled ? EFFECTS.find((e) => e.key === s.effect)!.name : 'Off'
  }
</script>

<div class="page">
  <header>
    <h1>States</h1>
    <p class="muted">Choose how each session state looks on your lamps.</p>
  </header>

  <div class="columns">
    <div class="list">
      {#each STATES as s (s.key)}
                <button class="state" aria-pressed={selected === s.key} onclick={() => (selected = s.key)}>
          <span
            class={['orb', { 'lit': snap.states[s.key].enabled, 'off': !snap.states[s.key].enabled }]}
            style:--c={snap.states[s.key].color === 'keep' ? '#e8eaee' : snap.states[s.key].color}
            style:--size="28px"
            aria-hidden="true"
          ></span>
          <span class="state-text">
            <span class="state-name">{s.name}</span>
            <span class="small muted">{s.when}</span>
          </span>
          <span class="small effect">{effectName(snap.states[s.key])}</span>
        </button>
      {/each}
      <p class="small muted hint">
        With several sessions open, lamps show the most urgent state: needs input, then plan ready, rate
        limited, error, working, thinking, compacting, finished.
      </p>
    </div>

    <section class="card editor" aria-label="Edit state">
      <div class="head">
        <span
          class={['orb lit', { 'off': !cur.enabled }]}
          style:--c={shown}
          style:--size="64px"
          style:animation
          aria-hidden="true"
        ></span>
        <div class="grow">
          <h2>{meta.name}</h2>
          <span class="small muted">{meta.when}</span>
        </div>
        <label class="toggle">
          <input type="checkbox" checked={cur.enabled} onchange={(e) => patch({ enabled: e.currentTarget.checked })} />
          Show on lamps
        </label>
      </div>

      <fieldset disabled={!cur.enabled}>
        <div class="field">
          <span class="label">Colour</span>
          <div class="swatches">
            {#each swatches as [hex, name] (hex)}
              <button class="swatch" aria-label={name} aria-pressed={cur.color === hex} onclick={() => patch({ color: hex })}>
                <span style:background={hex}></span>
              </button>
            {/each}
            <label class={['swatch custom', { 'on': custom }]} aria-label="Custom colour">
              <span style:background={custom ? cur.color : 'conic-gradient(#ff3b30, #ffd60a, #30d158, #40c8e0, #2f7bff, #a259ff, #ff3b30)'}></span>
              <input type="color" value={custom ? cur.color : '#2f7bff'} oninput={(e) => patch({ color: e.currentTarget.value })} />
            </label>
          </div>
          <button class="pill keep" aria-pressed={cur.color === 'keep'} onclick={() => patch({ color: cur.color === 'keep' ? '#2f7bff' : 'keep' })}>
            Keep the lamp's own colour
          </button>
        </div>

        <div class="field">
          <label class="label" for="brightness">Brightness: {cur.brightness} %</label>
          <input id="brightness" type="range" min="1" max="100" value={cur.brightness} oninput={(e) => patch({ brightness: Number(e.currentTarget.value) })} />
          {#if cur.brightness > snap.hue.max_brightness}
            <span class="small muted">Limited to {snap.hue.max_brightness} % by the maximum brightness under Lamps.</span>
          {/if}
        </div>

        <div class="field">
          <span class="label">Effect</span>
          <div class="line">
            {#each EFFECTS as e (e.key)}
              <button class="pill" aria-pressed={cur.effect === e.key} onclick={() => patch({ effect: e.key })}>{e.name}</button>
            {/each}
          </div>
        </div>

        <div class="field">
          <span class="label">Speed (pulse and blink)</span>
          <div class="line">
            {#each speeds as [key, name] (key)}
              <button class="pill" disabled={!timed} aria-pressed={cur.speed === key} onclick={() => patch({ speed: key })}>{name}</button>
            {/each}
          </div>
        </div>

        <div class="field">
          <span class="label">Fade in</span>
          <div class="line">
            {#each fades as [ms, name] (ms)}
              <button class="pill" aria-pressed={cur.transition_ms === ms} onclick={() => patch({ transition_ms: ms })}>{name}</button>
            {/each}
          </div>
        </div>

        {#if selected === 'done'}
          <div class="field">
            <label class="label" for="hold">Stays for {cur.hold_seconds} seconds, then lamps go back to normal</label>
            <input id="hold" type="range" min="5" max="120" step="5" value={cur.hold_seconds} oninput={(e) => patch({ hold_seconds: Number(e.currentTarget.value) })} />
            <label class="toggle">
              <input type="checkbox" checked={snap.done_until_seen} onchange={(e) => saveUntilSeen(e.currentTarget.checked)} />
              Stay lit until I have seen it
            </label>
            {#if snap.done_until_seen}
              <span class="small muted">
                The time above then only runs while you are at the PC, and starts again when you come back. Opening
                SessionGlow or sending the session a new prompt clears it at once. During quiet hours and while paused
                nothing is kept.
              </span>
              <label class="label" for="limit">Seen or not, lamps go back to normal after {minutes(snap.done_limit_minutes)}</label>
              <input
                id="limit"
                type="range"
                min="10"
                max="240"
                step="10"
                value={snap.done_limit_minutes}
                oninput={(e) => (snap.done_limit_minutes = Number(e.currentTarget.value))}
                onchange={() => saveUntilSeen()}
              />
            {/if}
          </div>
        {/if}
      </fieldset>

      <div class="field">
        <span class="label">Sound</span>
        <div class="line">
          {#each SOUNDS as s (s.key)}
            <button
              class="pill"
              aria-pressed={cur.sound === s.key}
              onclick={() => chooseSound(s.key)}>{s.name}</button
            >
          {/each}
        </div>
        {#if cur.sound === 'own' && cur.sound_file}
          <div class="line own">
            <span class="file">{cur.sound_file}</span>
            <button class="btn" onclick={pickSound}>Choose another file</button>
          </div>
          <span class="small muted">SessionGlow keeps its own copy and plays the first 10 seconds.</span>
        {/if}
        <span class="small muted">Plays once when the lamps switch to this state, also when the state is off for the lamps.</span>
      </div>

      {#if waitsForUser(selected)}
        <div class="field">
          <span class="label">While it waits (needs input and plan ready)</span>
          <label class="toggle">
            <input type="checkbox" checked={esc.enabled} onchange={(e) => saveEscalation({ enabled: e.currentTarget.checked })} />
            Get stronger the longer it waits
          </label>
          {#if esc.enabled}
            <label class="label" for="esc-first">After {minutes(esc.after_minutes)}: one speed faster, at full brightness</label>
            <input
              id="esc-first"
              type="range"
              min="1"
              max="30"
              value={esc.after_minutes}
              oninput={(e) => (esc.after_minutes = Number(e.currentTarget.value))}
              onchange={() => saveEscalation()}
            />
            <label class="label" for="esc-second">
              {esc.then_after_minutes ? `After a further ${minutes(esc.then_after_minutes)}: fast blink` : 'No second step'}
            </label>
            <input
              id="esc-second"
              type="range"
              min="0"
              max="60"
              step="5"
              value={esc.then_after_minutes}
              oninput={(e) => (esc.then_after_minutes = Number(e.currentTarget.value))}
              onchange={() => saveEscalation()}
            />
            <label class="toggle">
              <input type="checkbox" checked={esc.repeat_sound} onchange={(e) => saveEscalation({ repeat_sound: e.currentTarget.checked })} />
              Play the sound again at each step
            </label>
            <span class="small muted">
              Counts from the session that has waited longest and starts over once it is answered. Paused lamps and
              quiet hours stay dark, and the maximum brightness under Lamps still applies.
            </span>
          {/if}
        </div>
      {/if}

      {#if error}<p class="note bad" role="alert">{error}</p>{/if}

      <div class="line actions">
        <button class="btn primary" disabled={!cur.enabled || previewing || !snap.has_lamps} onclick={preview}>
          {previewing ? 'Showing on lamps…' : 'Preview on lamps'}
        </button>
        <button class="btn" onclick={reset}>Reset to default</button>
      </div>
      {#if !snap.has_lamps}
        <p class="small muted">Connect and tick a lamp under Lamps to preview.</p>
      {/if}
    </section>
  </div>
</div>

<style>
  .list {
    flex: 1 1 320px;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .state {
    display: flex;
    align-items: center;
    gap: 14px;
    min-height: 68px;
    padding: 10px 14px;
    text-align: left;
    border-radius: 12px;
    border: 1px solid var(--line);
    background: none;
    transition:
      background 120ms,
      border-color 120ms;
  }

  .state:hover {
    border-color: var(--line-strong);
  }

  .state[aria-pressed='true'] {
    border-color: var(--text);
    background: var(--panel);
  }

  .state-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .state-name {
    font-weight: 600;
  }

  .effect {
    flex: none;
    color: var(--text-2);
  }

  .hint {
    margin-top: 8px;
    max-width: 52ch;
  }

  /* A disabled state is drawn as an unlit lamp: ring only. */
  .orb.off {
    background: none;
    box-shadow: inset 0 0 0 2px var(--line-strong);
  }

  .editor {
    flex: 1.3 1 380px;
    padding: 24px;
    display: flex;
    flex-direction: column;
    gap: 22px;
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 20px;
  }

  h2 {
    font-size: 20px;
    line-height: 26px;
    font-weight: 600;
  }

  .toggle {
    display: flex;
    align-items: center;
    min-height: 44px;
    margin-left: -12px;
  }

  fieldset {
    margin: 0;
    padding: 0;
    border: none;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 22px;
    transition: opacity 150ms;
  }

  fieldset:disabled {
    opacity: 0.4;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .swatches {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-left: -7px;
  }

  .swatch {
    position: relative;
    width: 44px;
    height: 44px;
    padding: 0;
    border: none;
    border-radius: 50%;
    background: none;
    display: flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
  }

  .swatch span {
    width: 30px;
    height: 30px;
    border-radius: 50%;
    outline: 2px solid transparent;
    outline-offset: 3px;
    transition: outline-color 120ms;
  }

  .swatch:hover span {
    outline-color: var(--line-strong);
  }

  .swatch[aria-pressed='true'] span,
  .swatch.on span {
    outline-color: var(--text);
  }

  .custom input {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    opacity: 0;
    cursor: pointer;
  }

  .custom:focus-within {
    outline: 2px solid var(--text);
    outline-offset: 2px;
  }

  .own {
    align-items: center;
  }

  .file {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .keep {
    align-self: flex-start;
  }

  .actions {
    padding-top: 4px;
  }
</style>

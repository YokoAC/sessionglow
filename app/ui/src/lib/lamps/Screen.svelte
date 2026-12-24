<script lang="ts">
  import { onMount } from 'svelte'
  import { call, message } from '../api'
  import { app } from '../store.svelte'
  import type { Monitor, Screen } from '../types'

  const screen = $derived(app.snap!.screen)
  let error = $state('')

  const styles: { key: Screen['style']; name: string }[] = [
    { key: 'off', name: 'Off' },
    { key: 'edge', name: 'Glowing edge' },
    { key: 'bar', name: 'Bar at the top' },
    { key: 'lamp', name: 'Lamp in the corner' },
  ]

  let monitors = $state<Monitor[]>([])
  onMount(() => call<Monitor[]>('screens').then((all) => (monitors = all), (e) => (error = message(e))))
  /** The screen in use: the chosen one, else (or when it is unplugged) the main one. */
  const current = $derived(monitors.find((m) => m.id === screen.monitor) ?? monitors.find((m) => m.main))

  function set(change: Partial<Screen>) {
    Object.assign(screen, change)
    call('set_screen', { screen: $state.snapshot(screen) }).then(() => (error = ''), (e) => (error = message(e)))
  }
</script>

<section class="card stack">
  <h2 class="label" id="screen-title">On this PC's screen</h2>
  <div class="line" role="group" aria-labelledby="screen-title">
    {#each styles as s (s.key)}
      <button class="pill" aria-pressed={screen.style === s.key} onclick={() => set({ style: s.key })}>{s.name}</button>
    {/each}
  </div>
  {#if screen.style !== 'off'}
    <p class="small muted">Same colours and effects as the lamps. Clicks go through it.</p>
    {#if monitors.length > 1}
      <div class="line" role="group" aria-label="Which screen, from left to right">
        {#each monitors as m, i (m.id)}
          <button class="pill" aria-pressed={m === current} onclick={() => set({ monitor: m.id })}>
            Screen {i + 1}, {m.width} × {m.height}{m.main ? ' (main)' : ''}
          </button>
        {/each}
      </div>
      <p class="small muted">Screens are listed from left to right. The one you pick lights up for a moment.</p>
    {/if}
    <div class="option">
      <input id="screen-working" type="checkbox" checked={screen.while_working} onchange={(e) => set({ while_working: e.currentTarget.checked })} />
      <label for="screen-working">Also while sessions are thinking, working or compacting</label>
    </div>
  {/if}
  <div class="option">
    <input id="screen-flash" type="checkbox" checked={screen.flash_taskbar} onchange={(e) => set({ flash_taskbar: e.currentTarget.checked })} />
    <label for="screen-flash">Flash SessionGlow in the taskbar while a session waits for me</label>
  </div>
  {#if error}<p class="note bad" role="alert">{error}</p>{/if}
</section>

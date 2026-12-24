<script lang="ts">
  import { call, message } from '../api'
  import How from './How.svelte'
  import { lamps, load, type LifxBulb } from './store.svelte'

  let searching = $state(false)
  let searched = $state(false)
  let host = $state('')
  let error = $state('')

  /** Run a command that changes the list of bulbs, then read the list again. */
  async function run(cmd: string, args?: Record<string, unknown>) {
    searching = true
    error = ''
    try {
      await call(cmd, args)
    } catch (e) {
      error = message(e)
    }
    await load('lifx')
    searching = false
  }

  async function search() {
    await run('lifx_discover')
    searched = true
  }

  async function add() {
    await run('lifx_add', { host: host.trim() })
    if (!error) host = ''
  }

  const name = (bulb: LifxBulb) => bulb.label || 'Unnamed bulb'
</script>

<section class="card stack" aria-label="LIFX">
  <div class="line">
    <h2 class="label grow">LIFX</h2>
    <button class={['btn', { primary: !lamps.lifx.length }]} disabled={searching} onclick={search}>
      {searching ? 'Searching…' : lamps.lifx.length ? 'Search again' : 'Find my bulbs'}
    </button>
  </div>

  {#each lamps.lifx as bulb (bulb.serial)}
    <div class="line">
      <div class="grow">
        <div class="strong">{name(bulb)}</div>
        <div class="small muted">At {bulb.address.split(':')[0]}</div>
      </div>
      <button class="btn" disabled={searching} aria-label="Remove {name(bulb)}" onclick={() => run('lifx_remove', { serial: bulb.serial })}>
        Remove
      </button>
    </div>
  {:else}
    {#if searched && !searching && !error}
      <p class="small muted" aria-live="polite">
        No bulb answered. Check that the bulbs have power and are on the same network, or add one by its IP address.
      </p>
    {/if}
  {/each}

  <form class="line" onsubmit={(e) => (e.preventDefault(), add())}>
    <label class="small muted" for="lifx-host">Bulb IP address</label>
    <input id="lifx-host" type="text" class="grow" placeholder="192.168.1.30" bind:value={host} />
    <button class="btn" disabled={searching || !host.trim()}>Add</button>
  </form>
  {#if error}<p class="note bad" role="alert">{error}</p>{/if}

  <How name="LIFX">
    <p>
      SessionGlow talks to the bulbs directly on your network, without a LIFX account or cloud. Bulbs that are found are
      listed under All lamps, where you tick the ones that follow. The first search may make Windows ask whether
      SessionGlow may use the network; allow it for private networks.
    </p>
    <p>Not yet tried with a real bulb.</p>
  </How>
</section>

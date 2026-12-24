<script lang="ts">
  import { call, message } from '../api'
  import How from './How.svelte'
  import { lamps, load, wledKind, type WledDevice } from './store.svelte'

  let found = $state<WledDevice[] | null>(null)
  let searching = $state(false)
  let busy = $state(false)
  let host = $state('')
  let error = $state('')

  /** Run a change, show why it failed, then read the list again. */
  async function run(cmd: string, address: string) {
    busy = true
    error = ''
    try {
      await call(cmd, { host: address })
      if (cmd === 'wled_add') host = ''
      const left = found?.filter((d) => d.host !== address)
      found = left?.length ? left : null
    } catch (e) {
      error = message(e)
    }
    await load('wled')
    busy = false
  }

  async function search() {
    searching = true
    const all = await call<WledDevice[]>('wled_discover').catch(() => [])
    found = all.filter((d) => !lamps.wled.some((mine) => mine.host === d.host))
    searching = false
  }
</script>

<section class="card stack" aria-label="WLED">
  <h2 class="label">WLED</h2>
  {#each lamps.wled as device (device.host)}
    <div class="line">
      <div class="grow">
        <div class="strong">{device.name}</div>
        <div class="small muted">{device.error ? 'Not reachable' : 'Connected'} at {device.host}</div>
      </div>
      <button class="btn" disabled={busy} aria-label="Remove {device.name}" onclick={() => run('wled_remove', device.host)}>
        Remove
      </button>
    </div>
  {/each}

  {#if found}
    <span class="label" aria-live="polite">{found.length ? 'Found on your network' : 'No new WLED device answered'}</span>
    {#each found as device (device.host)}
      <div class="line">
        <div class="grow">
          <div class="strong">{device.name}</div>
          <div class="small muted">{wledKind(device)}, at {device.host}</div>
        </div>
        <button class="btn primary" disabled={busy} aria-label="Add {device.name}" onclick={() => run('wled_add', device.host)}>Add</button>
      </div>
    {/each}
  {/if}

  <form class="line" onsubmit={(e) => (e.preventDefault(), run('wled_add', host.trim()))}>
    <label class="small muted" for="wled-host">Device address</label>
    <input id="wled-host" type="text" class="grow" placeholder="192.168.1.50 or wled-desk.local" bind:value={host} />
    <button class="btn" disabled={busy || !host.trim()}>Add</button>
    <button class="btn" type="button" disabled={searching} onclick={search}>
      {searching ? 'Searching…' : 'Find on my network'}
    </button>
  </form>
  {#if error}<p class="note bad" role="alert">{error}</p>{/if}

  <How name="WLED">
    <p>
      SessionGlow talks to each device on your network, nothing goes to the cloud. A device follows as one lamp: all its
      segments show the same state. Pulse and blink run as the device's own Breathe and Blink effects. Afterwards it goes
      back to how it was, preset or playlist included.
    </p>
    <p>Not yet tried with a real device.</p>
  </How>
</section>

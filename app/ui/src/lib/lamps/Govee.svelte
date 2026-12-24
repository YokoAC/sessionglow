<script lang="ts">
  import { call, message } from '../api'
  import How from './How.svelte'
  import { goveeName, lamps, saveGovee, searchGovee, type GoveeDevice } from './store.svelte'

  let searched = $state(false)
  let searching = $state(false)
  let adding = $state(false)
  let ip = $state('')
  let error = $state('')

  const mine = $derived(lamps.govee.devices)
  const found = $derived(lamps.goveeLamps.filter((l) => !mine.some((d) => d.id === l.id)))

  async function search() {
    searching = true
    await searchGovee()
    searching = false
    searched = true
  }

  function add({ id, ip, sku }: GoveeDevice) {
    if (!mine.some((d) => d.id === id)) lamps.govee.devices.push({ id, ip, sku })
    saveGovee()
  }

  function remove(device: GoveeDevice) {
    lamps.govee.devices = mine.filter((d) => d.id !== device.id)
    lamps.govee.paused = lamps.govee.paused.filter((id) => id !== device.id)
    saveGovee()
  }

  async function addByAddress() {
    adding = true
    error = ''
    try {
      const device = await call<GoveeDevice>('govee_add', { ip })
      // It has just answered; whether it is lit is read with the next load.
      if (!lamps.goveeLamps.some((l) => l.id === device.id)) lamps.goveeLamps.push({ ...device, on: true })
      add(device)
      ip = ''
    } catch (e) {
      error = message(e)
    }
    adding = false
  }
</script>

<section class="card stack" aria-label="Govee">
  <div class="line">
    <h2 class="label grow">Govee</h2>
    <button class={['btn', !mine.length && 'primary']} disabled={searching} onclick={search}>
      {searching ? 'Searching…' : 'Find Govee lamps'}
    </button>
  </div>
  {#if !mine.length}
    <p class="small muted">
      First switch on <strong>LAN Control</strong> for each lamp: in the Govee Home app, open the lamp, then its settings.
    </p>
  {/if}

  {#each mine as device (device.id)}
    <div class="line">
      <div class="grow strong">{goveeName(device)}</div>
      <button class="btn" aria-label="Remove {goveeName(device)}" onclick={() => remove(device)}>Remove</button>
    </div>
  {/each}

  {#if found.length}
    <span class="label" aria-live="polite">Found on your network</span>
    {#each found as device (device.id)}
      <div class="line">
        <div class="grow strong">{goveeName(device)}</div>
        <button class="btn primary" aria-label="Add {goveeName(device)}" onclick={() => add(device)}>Add</button>
      </div>
    {/each}
  {:else if searched && !searching}
    <p class="small muted" aria-live="polite">No new lamp answered. Check LAN Control, or enter the lamp's IP address.</p>
  {/if}

  <form class="line" onsubmit={(e) => (e.preventDefault(), addByAddress())}>
    <label class="small muted" for="govee-ip">Lamp IP address</label>
    <input id="govee-ip" type="text" class="grow" placeholder="192.168.1.23" bind:value={ip} />
    <button class="btn" disabled={!ip.trim() || adding}>{adding ? 'Asking…' : 'Add'}</button>
  </form>
  {#if error || lamps.errors.govee}<p class="note bad" role="alert">{error || lamps.errors.govee}</p>{/if}

  <How name="Govee">
    <p>
      Lamps are driven directly on your network (Govee LAN control), without a Govee account or cloud. A lamp without LAN
      Control cannot be found. If the switch is missing in the Govee Home app, the model does not support it, or the lamp
      needs a restart: unplug it, plug it in again and wait up to 30 minutes.
    </p>
    <p>
      Windows may ask whether SessionGlow may use the network. Allow it for private networks, otherwise the lamps'
      answers are blocked.
    </p>
    <p>
      Govee lamps cannot fade on the network, so pulse and blink jump between two levels. Afterwards a lamp goes back to
      its power, brightness and colour; a scene or per-segment colours do not come back.
    </p>
    <p>Not yet tried with a real device.</p>
  </How>
</section>

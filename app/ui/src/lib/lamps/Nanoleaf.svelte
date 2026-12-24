<script lang="ts">
  import { call, message } from '../api'
  import Disconnect from './Disconnect.svelte'
  import How from './How.svelte'
  import { lamps, load, product, type NanoleafDevice } from './store.svelte'

  interface Found {
    name: string
    address: string
    model: string | null
  }

  const devices = $derived(lamps.nanoleaf)
  let error = $state('')

  // Adding a device: idle -> searching -> choose -> waiting for the power button.
  let step = $state<'idle' | 'searching' | 'choose' | 'pairing'>('idle')
  let found = $state<Found[]>([])
  let manual = $state('')
  let secondsLeft = $state(30)

  const failed = (e: unknown) => (error = message(e))

  async function search() {
    step = 'searching'
    error = ''
    found = await call<Found[]>('nanoleaf_discover').catch(() => [])
    step = 'choose'
  }

  async function pair(address: string) {
    step = 'pairing'
    error = ''
    secondsLeft = 30
    const countdown = setInterval(() => (secondsLeft = Math.max(0, secondsLeft - 1)), 1000)
    try {
      await call('nanoleaf_pair', { address })
      await load('nanoleaf')
      step = 'idle'
    } catch (e) {
      failed(e)
      step = 'choose'
    } finally {
      clearInterval(countdown)
    }
  }

  async function forget(device: NanoleafDevice) {
    error = ''
    await call('nanoleaf_forget', { id: device.id }).catch(failed)
    await load('nanoleaf')
  }
</script>

<section class="card stack" aria-label="Nanoleaf">
  <h2 class="label">Nanoleaf</h2>

  {#each devices as device (device.id)}
    <div class="line">
      <div class="grow">
        <div class="strong">{device.name}</div>
        <div class="small muted">{product(device.model)} at {device.address}</div>
      </div>
      <Disconnect name={device.name} again="To connect again, you hold its power button." onconfirm={() => forget(device)} />
    </div>
  {/each}

  {#if step === 'pairing'}
    <div class="line">
      <span class="count" aria-hidden="true">{secondsLeft}</span>
      <div class="grow">
        <div class="strong">Hold the power button for 5 to 7 seconds, until its light starts flashing</div>
        <div class="small muted" aria-live="polite">Waiting for the device, {secondsLeft} seconds left.</div>
      </div>
    </div>
  {:else if step === 'searching'}
    <div class="line">
      <span class="orb searching" style:--c="var(--text-2)" aria-hidden="true"></span>
      <div class="strong" aria-live="polite">Looking for Nanoleaf devices on your network…</div>
    </div>
  {:else if step === 'choose'}
    {#if found.length}
      <span class="label">Found on your network</span>
      {#each found as device (device.address)}
        <div class="line">
          <div class="grow">
            <div class="strong">{device.name}</div>
            <div class="small muted">{product(device.model)} at {device.address}</div>
          </div>
          <button class="btn primary" onclick={() => pair(device.address)}>Connect</button>
        </div>
      {/each}
    {:else}
      <div class="strong">No device answered</div>
      <p class="small muted">Check that it is powered and on the same network, or enter its IP address.</p>
    {/if}
    <form class="line" onsubmit={(e) => (e.preventDefault(), pair(manual.trim()))}>
      <label class="small muted" for="nl-address">Device IP address</label>
      <input id="nl-address" type="text" class="grow" placeholder="192.168.1.30" bind:value={manual} />
      <button class="btn" disabled={!manual.trim()}>Connect</button>
      <button class="btn" type="button" onclick={search}>Search again</button>
      <button class="btn" type="button" onclick={() => (step = 'idle')}>Cancel</button>
    </form>
  {:else}
    <div class="line">
      <div class="grow small muted">
        {devices.length ? '' : 'SessionGlow talks to the device on your network. Nothing goes to the cloud.'}
      </div>
      <button class={['btn', !devices.length && 'primary']} onclick={search}>Add a Nanoleaf device</button>
    </div>
  {/if}
  {#if error}<p class="note bad" role="alert">{error}</p>{/if}

  <How name="Nanoleaf">
    <p>
      For Light Panels, Canvas, Shapes, Elements and Lines. The whole device shows one colour; pulse and blink are played
      by the panels themselves. When you pause or your sessions end, the scene that was running comes back.
    </p>
    <p>
      Wi-Fi Essentials (the newer strips, string lights and bulbs) open their pairing window from the Nanoleaf app
      instead: device settings, Connect to API. Essentials that use Thread or Bluetooth cannot be reached this way;
      connect those through Home Assistant.
    </p>
    <p>Not yet tried with a real device.</p>
  </How>
</section>

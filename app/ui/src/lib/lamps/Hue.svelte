<script lang="ts">
  import { onMount } from 'svelte'
  import { call, message, onPairTick } from '../api'
  import { app, reload } from '../store.svelte'
  import type { Bridge } from '../types'
  import Disconnect from './Disconnect.svelte'
  import { change, lamps, load } from './store.svelte'

  const hue = $derived(app.snap!.hue)

  // Bridge setup: idle -> searching -> (found | none) -> waiting for the button.
  let step = $state<'idle' | 'searching' | 'choose' | 'pairing'>('idle')
  let found = $state<Bridge[]>([])
  let manualHost = $state('')
  let secondsLeft = $state(30)
  let bridgeError = $state('')

  onMount(() => {
    const stop = onPairTick((left) => (secondsLeft = left))
    return () => stop.then((off) => off())
  })

  async function search() {
    step = 'searching'
    bridgeError = ''
    found = await call<Bridge[]>('discover').catch(() => [])
    step = 'choose'
  }

  async function pair(host: string) {
    step = 'pairing'
    secondsLeft = 30
    bridgeError = ''
    try {
      await call('pair', { host })
      await reload()
      step = 'idle'
      await load('hue')
    } catch (e) {
      bridgeError = message(e)
      step = 'choose'
    }
  }

  async function disconnect() {
    await change('hue', 'hue_disconnect', {})
    await reload()
    if (!lamps.errors.hue) await load('hue')
  }
</script>

<section class="card stack" aria-label="Hue Bridge">
  {#if step === 'pairing'}
    <div class="line">
      <span class="count" aria-hidden="true">{secondsLeft}</span>
      <div class="grow">
        <div class="strong">Press the round button on top of the bridge</div>
        <div class="small muted" aria-live="polite">Waiting for the button, {secondsLeft} seconds left.</div>
      </div>
    </div>
  {:else if hue.paired && step === 'idle'}
    <div class="line">
      <span class="orb" style:--c="var(--ok)" aria-hidden="true"></span>
      <div class="grow">
        <div class="strong">Hue Bridge connected</div>
        <div class="small muted">At {hue.bridge_host}, paired with the link button.</div>
      </div>
      <button class="btn" onclick={search}>Search again</button>
      <Disconnect name="the Hue Bridge" again="To connect again, you press the button on the bridge." onconfirm={disconnect} />
    </div>
  {:else if step === 'idle'}
    <div class="line">
      <span class="orb off" aria-hidden="true"></span>
      <div class="grow">
        <div class="strong">No Hue Bridge connected yet</div>
        <div class="small muted">SessionGlow talks to the bridge on your network. Nothing goes to the cloud.</div>
      </div>
      <button class="btn primary" onclick={search}>Find my bridge</button>
    </div>
  {:else if step === 'searching'}
    <div class="line">
      <span class="orb searching" style:--c="var(--text-2)" aria-hidden="true"></span>
      <div class="strong" aria-live="polite">Looking for a bridge on your network…</div>
    </div>
  {:else}
    {#if found.length}
      <span class="label">Found on your network</span>
      {#each found as bridge (bridge.host)}
        <div class="line">
          <div class="grow">
            <div class="strong">Hue Bridge at {bridge.host}</div>
            {#if bridge.id}<div class="small muted">Id {bridge.id}</div>{/if}
          </div>
          <button class="btn primary" onclick={() => pair(bridge.host)}>Connect</button>
        </div>
      {/each}
    {:else}
      <div class="strong">No bridge answered</div>
      <p class="small muted">Check that the bridge is powered and on the same network, or enter its IP address.</p>
    {/if}
    <form class="line" onsubmit={(e) => (e.preventDefault(), pair(manualHost.trim()))}>
      <label class="small muted" for="host">Bridge IP address</label>
      <input id="host" type="text" class="grow" placeholder="192.168.1.20" bind:value={manualHost} />
      <button class="btn" disabled={!manualHost.trim()}>Connect</button>
      <button class="btn" type="button" onclick={search}>Search again</button>
    </form>
  {/if}
  {#if lamps.errors.hue}<p class="note bad" role="alert">{lamps.errors.hue}</p>{/if}
  {#if bridgeError}<p class="note bad" role="alert">{bridgeError}</p>{/if}
</section>

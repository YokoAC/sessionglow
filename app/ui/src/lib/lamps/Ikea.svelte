<script lang="ts">
  import { onMount } from 'svelte'
  import { call, message, onPairTick } from '../api'
  import type { Bridge } from '../types'
  import Disconnect from './Disconnect.svelte'
  import How from './How.svelte'
  import { change, lamps, load } from './store.svelte'

  const ikea = $derived(lamps.ikea)

  // Hub setup: idle -> searching -> choose -> waiting for the button.
  let step = $state<'idle' | 'searching' | 'choose' | 'pairing'>('idle')
  let found = $state<Bridge[]>([])
  let manualHost = $state('')
  let secondsLeft = $state(60)
  let hubError = $state('')

  onMount(() => {
    const stop = onPairTick((left) => (secondsLeft = left))
    return () => stop.then((off) => off())
  })

  async function search() {
    step = 'searching'
    hubError = ''
    found = await call<Bridge[]>('ikea_discover').catch(() => [])
    step = 'choose'
  }

  async function pair(host: string) {
    step = 'pairing'
    secondsLeft = 60
    hubError = ''
    try {
      await call('ikea_pair', { host })
      step = 'idle'
      await load('ikea')
    } catch (e) {
      hubError = message(e)
      step = 'choose'
    }
  }

  async function disconnect() {
    await change('ikea', 'ikea_disconnect', {})
    if (!lamps.errors.ikea) await load('ikea')
  }
</script>

<section class="card stack" aria-label="IKEA Dirigera hub">
  <h2 class="label">IKEA</h2>
  {#if step === 'pairing'}
    <div class="line">
      <span class="count" aria-hidden="true">{secondsLeft}</span>
      <div class="grow">
        <div class="strong">Press the action button on the bottom of the Dirigera hub</div>
        <div class="small muted" aria-live="polite">Waiting for the button, {secondsLeft} seconds left.</div>
      </div>
    </div>
  {:else if ikea.paired && step === 'idle'}
    <div class="line">
      <span class="orb" style:--c="var(--ok)" aria-hidden="true"></span>
      <div class="grow">
        <div class="strong">Dirigera hub connected</div>
        <div class="small muted">At {ikea.host}, paired with the action button.</div>
      </div>
      <button class="btn" onclick={search}>Search again</button>
      <Disconnect name="the Dirigera hub" again="To connect again, you press the button on the hub." onconfirm={disconnect} />
    </div>
  {:else if step === 'idle'}
    <div class="line">
      <span class="orb off" aria-hidden="true"></span>
      <div class="grow">
        <div class="strong">No Dirigera hub connected yet</div>
        <div class="small muted">SessionGlow talks to the hub on your network. No IKEA account, nothing goes to the cloud.</div>
      </div>
      <button class="btn primary" onclick={search}>Find my hub</button>
    </div>
  {:else if step === 'searching'}
    <div class="line">
      <span class="orb searching" style:--c="var(--text-2)" aria-hidden="true"></span>
      <div class="strong" aria-live="polite">Looking for a hub on your network…</div>
    </div>
  {:else}
    {#if found.length}
      <span class="label">Found on your network</span>
      {#each found as hub (hub.host)}
        <div class="line">
          <div class="grow">
            <div class="strong">Dirigera hub at {hub.host}</div>
            {#if hub.id}<div class="small muted">{hub.id}</div>{/if}
          </div>
          <button class="btn primary" onclick={() => pair(hub.host)}>Connect</button>
        </div>
      {/each}
    {:else}
      <div class="strong">No hub answered</div>
      <p class="small muted">Check that the hub is powered and on the same network, or enter its IP address.</p>
    {/if}
    <form class="line" onsubmit={(e) => (e.preventDefault(), pair(manualHost.trim()))}>
      <label class="small muted" for="ikea-host">Hub IP address</label>
      <input id="ikea-host" type="text" class="grow" placeholder="192.168.1.30" bind:value={manualHost} />
      <button class="btn" disabled={!manualHost.trim()}>Connect</button>
      <button class="btn" type="button" onclick={search}>Search again</button>
    </form>
  {/if}
  {#if hubError}<p class="note bad" role="alert">{hubError}</p>{/if}

  {#if lamps.errors.ikea}<p class="note bad" role="alert">{lamps.errors.ikea}</p>{/if}

  <How name="IKEA">
    <p>
      Uses a local interface of the Dirigera hub that IKEA does not document and may change. No IKEA account, nothing goes
      to the cloud.
    </p>
    <p>Not yet tried with a real hub.</p>
  </How>
</section>

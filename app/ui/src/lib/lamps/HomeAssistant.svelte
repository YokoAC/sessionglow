<script lang="ts">
  import { call, message } from '../api'
  import Disconnect from './Disconnect.svelte'
  import How from './How.svelte'
  import { lamps, load } from './store.svelte'

  const status = $derived(lamps.ha)

  let url = $state(lamps.ha.url ?? 'http://homeassistant.local:8123')
  let token = $state('')
  let typedLocal = $state(true)
  let busy = $state(false)
  let error = $state('')
  let tested = $state('')

  async function checkLocal() {
    typedLocal = !url.trim() || (await call<boolean>('ha_is_local', { url }))
  }

  async function run(work: () => Promise<unknown>) {
    busy = true
    error = ''
    tested = ''
    try {
      await work()
    } catch (e) {
      error = message(e)
    }
    busy = false
  }

  const connect = () =>
    run(async () => {
      await call('ha_connect', { url, token: token || null })
      token = ''
      await load('ha')
    })

  const test = () => run(async () => (tested = await call<string>('ha_test')))

  const disconnect = () =>
    run(async () => {
      await call('ha_disconnect')
      await load('ha')
    })

</script>

<section class="card stack" aria-label="Home Assistant">
  <h2 class="label">Home Assistant</h2>
  {#if status.url}
    <div class="line">
      <span class="orb" style:--c="var(--ok)" aria-hidden="true"></span>
      <div class="grow">
        <div class="strong">Home Assistant connected</div>
        <div class="small muted">At {status.url}, with your access token.</div>
      </div>
      <button class="btn" disabled={busy} onclick={test}>Test connection</button>
      <Disconnect name="Home Assistant" again="To connect again, you enter an access token." disabled={busy} onconfirm={disconnect} />
    </div>
    {#if tested}<p class="note" role="status">Connection works: {tested}.</p>{/if}
    {#if !status.local}
      <p class="note bad" role="alert">
        This address is not on your own network. Your access token travels over the internet with every command.
      </p>
    {/if}
  {:else}
    <div class="line">
      <span class="orb off" aria-hidden="true"></span>
      <div class="grow">
        <div class="strong">No Home Assistant connected yet</div>
        <div class="small muted">
          SessionGlow talks to your own Home Assistant at the address you enter, and to nothing else.
        </div>
      </div>
    </div>
    <form class="stack" onsubmit={(e) => (e.preventDefault(), connect())}>
      <div class="line">
        <label class="small muted field" for="ha-url">Address</label>
        <input id="ha-url" type="text" class="grow" placeholder="http://homeassistant.local:8123" bind:value={url} oninput={checkLocal} />
      </div>
      <div class="line">
        <label class="small muted field" for="ha-token">Access token</label>
        <input id="ha-token" type="password" class="grow" autocomplete="off" bind:value={token} />
        <button class="btn primary" disabled={busy || !url.trim() || !token.trim()}>
          {busy ? 'Connecting…' : 'Connect'}
        </button>
      </div>
      <p class="small muted">
        Create a long-lived access token in Home Assistant: your profile, Security, Long-lived access tokens. It is
        kept in the Windows credential store.
      </p>
      {#if !typedLocal}
        <p class="note bad" role="alert">
          This does not look like an address on your own network. Your access token would travel over the internet
          with every command.
        </p>
      {/if}
    </form>
  {/if}
  {#if error || lamps.errors.ha}<p class="note bad" role="alert">{error || lamps.errors.ha}</p>{/if}

  <How name="Home Assistant">
    <p>
      Works with every lamp Home Assistant controls, such as IKEA, Zigbee and Tuya lamps. Effects are sent as single
      commands, one light after the other, so fast blinking can look coarser than on Hue, and lamps that cannot fade step
      between bright and dim.
    </p>
    <p>Not yet tried with a real Home Assistant.</p>
  </How>
</section>

<style>
  .field {
    flex: 0 0 110px;
  }
</style>

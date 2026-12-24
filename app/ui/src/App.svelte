<script lang="ts">
  import { onMount } from 'svelte'
  import { call, message } from './lib/api'
  import { app, poll, reload } from './lib/store.svelte'
  import { stateColor, stateName } from './lib/types'
  import Lamps from './lib/Lamps.svelte'
  import States from './lib/States.svelte'
  import Connectors from './lib/Connectors.svelte'
  import Sessions from './lib/Sessions.svelte'
  import Room from './lib/Room.svelte'

  type Page = 'sessions' | 'room' | 'lamps' | 'states' | 'connectors'
  const pages: { key: Page; name: string }[] = [
    { key: 'sessions', name: 'Sessions' },
    { key: 'room', name: 'Room' },
    { key: 'lamps', name: 'Lamps' },
    { key: 'states', name: 'States' },
    { key: 'connectors', name: 'Connectors' },
  ]

  let page = $state<Page>('sessions')
  const snap = $derived(app.snap)
  const status = $derived(app.status)

  // GitHub is asked only on a click, never by itself.
  let update = $state<'' | 'checking' | 'latest' | { version: string } | { error: string }>('')

  async function checkUpdate() {
    update = 'checking'
    try {
      const version = await call<string | null>('check_update')
      update = version ? { version } : 'latest'
    } catch (e) {
      update = { error: message(e) }
    }
  }

  async function openDownload() {
    try {
      await call('open_download_page')
    } catch (e) {
      update = { error: message(e) }
    }
  }

  onMount(() => {
    // A fresh install has nothing to show until a bridge is paired: start there.
    reload().then(() => {
      if (snap && !snap.hue.paired) page = 'lamps'
    })
    poll()
    const timer = setInterval(poll, 1000)
    return () => clearInterval(timer)
  })

  const lit = $derived(status.state !== 'idle')
  const color = $derived(stateColor(snap, status.state))
  const count = $derived(status.sessions.length)
</script>

<div class="shell" style:--glow={lit ? color : 'transparent'}>
  <nav aria-label="Sections">
    <div class="brand">SessionGlow</div>
    <div class="links">
      {#each pages as p (p.key)}
        <button aria-current={page === p.key ? 'page' : undefined} onclick={() => (page = p.key)}>
          {p.name}
        </button>
      {/each}
    </div>
    <div class="now" aria-live="polite">
      <span class={['orb', { lit }]} style:--c={color} style:--size="14px" aria-hidden="true"></span>
      <span class="now-text">
        <span class="now-state">{status.paused ? 'Paused' : status.quiet ? 'Quiet hours' : stateName(status.state)}</span>
        <span class="small muted">
          {count === 0 ? 'No open sessions' : count === 1 ? '1 open session' : `${count} open sessions`}
        </span>
      </span>
    </div>
    {#if snap}
      <div class="version small muted">
        <span aria-live="polite">
          {#if typeof update === 'object' && 'version' in update}
            Version {update.version} is available.
          {:else if typeof update === 'object'}
            {update.error}
          {:else if update === 'latest'}
            Version {snap.version} is the latest.
          {:else}
            Version {snap.version}
          {/if}
        </span>
        {#if typeof update === 'object' && 'version' in update}
          <button onclick={openDownload}>Open download page</button>
        {:else}
          <button disabled={update === 'checking'} onclick={checkUpdate}>
            {update === 'checking' ? 'Checking…' : 'Check for updates'}
          </button>
        {/if}
      </div>
    {/if}
  </nav>

  <main>
    {#if !snap}
      <p class="muted">Loading…</p>
    {:else if page === 'sessions'}
      <Sessions />
    {:else if page === 'room'}
      <Room />
    {:else if page === 'lamps'}
      <Lamps />
    {:else if page === 'states'}
      <States />
    {:else}
      <Connectors />
    {/if}
  </main>
</div>

<style>
  .shell {
    position: relative;
    min-height: 100vh;
    display: grid;
    grid-template-columns: 232px minmax(0, 1fr);
    transition: --glow 700ms ease;
    isolation: isolate;
  }

  /* The signature: the current state's colour spills into the window like
     light from a lamp just out of frame. */
  .shell::before {
    content: '';
    position: fixed;
    inset: 0;
    z-index: -1;
    pointer-events: none;
    background:
      radial-gradient(720px circle at 0% 100%, color-mix(in srgb, var(--glow) 26%, transparent), transparent 70%),
      radial-gradient(900px circle at 100% 0%, color-mix(in srgb, var(--glow) 9%, transparent), transparent 70%);
  }

  nav {
    position: sticky;
    top: 0;
    height: 100vh;
    padding: 24px 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    background: color-mix(in srgb, var(--sidebar) 82%, transparent);
    border-right: 1px solid var(--line);
  }

  .brand {
    padding: 0 12px 20px;
    font-weight: 700;
    font-size: 17px;
    letter-spacing: -0.01em;
  }

  .links {
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex: 1;
  }

  .links button {
    display: flex;
    align-items: center;
    min-height: 44px;
    padding: 0 12px;
    border: none;
    border-radius: 8px;
    background: none;
    color: var(--text-2);
    text-align: left;
  }

  .links button:hover {
    background: color-mix(in srgb, var(--raised) 60%, transparent);
    color: var(--text);
  }

  .links button[aria-current='page'] {
    background: var(--raised);
    color: var(--text);
    font-weight: 600;
  }

  .now {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px;
    border-radius: 12px;
    border: 1px solid var(--line);
    background: color-mix(in srgb, var(--ground) 70%, transparent);
  }

  .now-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .now-state {
    font-weight: 600;
  }

  .version {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    padding: 8px 12px 0;
  }

  .version button {
    min-height: 44px;
    padding: 0;
    border: none;
    background: none;
    color: var(--text-2);
    text-decoration: underline;
    text-underline-offset: 3px;
  }

  .version button:hover {
    color: var(--text);
  }

  main {
    padding: 32px;
    min-width: 0;
  }

  @media (max-width: 760px) {
    .shell {
      grid-template-columns: minmax(0, 1fr);
    }

    nav {
      position: static;
      height: auto;
      padding: 12px;
      flex-direction: row;
      flex-wrap: wrap;
      align-items: center;
      border-right: none;
      border-bottom: 1px solid var(--line);
    }

    .brand {
      padding: 0 12px;
    }

    .links {
      flex-direction: row;
      flex-wrap: wrap;
    }

    .now {
      padding: 6px 12px;
    }

    main {
      padding: 20px 16px;
    }
  }
</style>

<script lang="ts">
  import { call, message } from './api'
  import { app, poll, reload } from './store.svelte'
  import { AGENTS, ago, type AgentName } from './types'

  const snap = $derived(app.snap!)
  const status = $derived(app.status)

  let error = $state('')
  let busy = $state(false)
  /** The agent whose settings or how-to is open. */
  let open = $state<AgentName | null>(null)

  const outdated = (agent: AgentName) => snap.agents_outdated.includes(agent)

  async function run(cmd: string, args?: Record<string, unknown>) {
    busy = true
    try {
      await call(cmd, args)
      error = ''
    } catch (e) {
      error = message(e)
    }
    await Promise.all([reload(), poll()])
    busy = false
  }

  async function setUsage(box: HTMLInputElement) {
    await run('set_usage', { enabled: box.checked })
    box.checked = snap.usage // it may have been refused
  }
</script>

<div class="page">
  <header>
    <h1>Connectors</h1>
    <p class="muted">Connect the coding agents that should report to SessionGlow. It reads the session id, event name, folder and subagent label, and whether a plan or a usage limit is meant. Nothing from the conversation.</p>
  </header>

  {#if snap.listen_error}
    <p class="note bad" role="alert">
      SessionGlow cannot receive events: port {snap.port} is in use ({snap.listen_error}). Close the other
      program or change the port in the config file, then restart.
    </p>
  {/if}

  <section class="card stack">
    <h2 class="label">Coding agents</h2>
    <div class="agents">
    {#each AGENTS as agent (agent.key)}
      <div class="agent stack">
        <div class="line">
          <span class={['orb', { 'off': !snap.agents[agent.key] }]} style:--c="var(--ok)" aria-hidden="true"></span>
          <span class="strong name">{agent.name}</span>
          <span class="small muted">{outdated(agent.key) ? 'Connected, update available' : snap.agents[agent.key] ? 'Connected' : 'Not connected'}</span>
        </div>
        <div class="line">
          {#if !snap.agents[agent.key]}
            <button class={['btn', { 'primary': agent.key === 'claude' }]} disabled={busy} aria-label="Connect {agent.name}" onclick={() => { open = agent.key; run('hooks_install', { agent: agent.key }) }}>Connect</button>
          {:else if outdated(agent.key)}
            <button class="btn primary" disabled={busy} aria-label="Update {agent.name}" onclick={() => run('hooks_install', { agent: agent.key })}>Update</button>
          {/if}
          <button
            class={snap.agents[agent.key] ? 'btn more' : 'help'}
            aria-expanded={open === agent.key}
            aria-controls="more-{agent.key}"
            aria-label={snap.agents[agent.key] ? `Settings for ${agent.name}` : `How connecting ${agent.name} works`}
            onclick={() => (open = open === agent.key ? null : agent.key)}>{snap.agents[agent.key] ? 'Settings' : 'How it works'}</button
          >
        </div>
        {#if outdated(agent.key)}<p class="small muted">Update so Claude Code shows no hook errors while SessionGlow is closed. Applies to new sessions.</p>{/if}
        {#if open === agent.key}
          <div class="stack" id="more-{agent.key}">
            {#if snap.agents[agent.key]}
              {#if agent.key === 'claude'}{@render usage()}{/if}
              <div class="line">
                {#if !outdated(agent.key)}
                  <button class="btn" disabled={busy} aria-label="Reconnect {agent.name}" onclick={() => run('hooks_install', { agent: agent.key })}>Reconnect</button>
                {/if}
                <button class="btn" disabled={busy} aria-label="Remove {agent.name}" onclick={() => run('hooks_uninstall', { agent: agent.key })}>Remove</button>
              </div>
            {/if}
            <p class="small muted">{agent.how} {agent.after}</p>
          </div>
        {/if}
      </div>
    {/each}
    </div>
    <p class="small muted">
      {#if status.last_event_seconds !== null}Last event {ago(status.last_event_seconds)}{status.last_event_seconds < 5 ? '' : ' ago'}.{:else}No event received yet.{/if}
    </p>
  </section>

  {#if error}<p class="note bad" role="alert">{error}</p>{/if}

  <section class="card stack">
    <h2 class="label">Background</h2>
    <div class="option">
      <input id="autostart" type="checkbox" checked={snap.autostart} onchange={(e) => run('set_autostart', { enabled: e.currentTarget.checked })} />
      <label for="autostart">Start SessionGlow when I sign in</label>
    </div>
    <div class="option">
      <input id="notify" type="checkbox" checked={snap.notify} onchange={(e) => run('set_notify', { enabled: e.currentTarget.checked })} />
      <label for="notify">Show a notification when a session needs input</label>
    </div>
    <p class="small muted pad">
      Closing this window keeps SessionGlow running. The tray icon takes the colour of the current state; its
      menu opens this window, pauses the lamps or quits.
    </p>
  </section>
</div>

{#snippet usage()}
  <div>
    <div class="option">
      <input id="usage" type="checkbox" disabled={busy} checked={snap.usage} onchange={(e) => setUsage(e.currentTarget)} />
      <label for="usage">Show my usage limits and context</label>
    </div>
    <p class="small muted">Shown under Sessions, for sessions started from now on.</p>
    <details>
      <summary class="small muted">How this works</summary>
      <p class="small muted">
        Adds a small mod (an add-on) named sessionglow to the skills folder of Claude Code. The mod sends the
        percentages, their reset times and the session id to SessionGlow on this PC, and reads nothing else.
        Switching it off deletes it. The limits need a Claude subscription and appear after the first answer.
      </p>
    </details>
  </div>
{/snippet}

<style>
  .strong {
    font-weight: 600;
  }

  /* Quiet text button beside the real actions. */
  .help {
    min-height: 44px;
    padding: 0 8px;
    border: 0;
    border-radius: 10px;
    background: none;
    color: var(--muted);
    font: inherit;
    text-decoration: underline;
    text-underline-offset: 3px;
    cursor: pointer;
  }

  .help:hover,
  .help[aria-expanded='true'] {
    color: var(--text);
  }

  /* A chevron that turns when the settings are open. */
  .more::after {
    content: '';
    display: inline-block;
    width: 7px;
    height: 7px;
    margin-left: 10px;
    border: solid currentColor;
    border-width: 0 1.5px 1.5px 0;
    rotate: 45deg;
    translate: 0 -3px;
  }

  .more[aria-expanded='true']::after {
    rotate: 225deg;
    translate: 0 1px;
  }

  .name {
    flex: 1;
  }

  .agents {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(340px, 100%), 1fr));
    gap: 12px;
    align-items: start;
  }

  .agent {
    padding: 16px;
    border: 1px solid var(--line);
    border-radius: 12px;
  }

  .orb.off {
    background: none;
    box-shadow: inset 0 0 0 2px var(--line-strong);
  }

  summary {
    display: flex;
    align-items: center;
    min-height: 44px;
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 3px;
  }

  .option {
    display: flex;
    align-items: center;
    min-height: 44px;
    margin-left: -12px;
  }
</style>

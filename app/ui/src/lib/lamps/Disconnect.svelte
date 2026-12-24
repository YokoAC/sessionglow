<script lang="ts">
  import { tick } from 'svelte'

  // `again`: what connecting again takes.
  let { name, again, disabled = false, onconfirm }: { name: string; again: string; disabled?: boolean; onconfirm: () => unknown } = $props()
  let asking = $state(false)
  let first = $state<HTMLButtonElement>()

  // The clicked button is replaced, so the keyboard focus moves to its successor.
  async function ask(on: boolean) {
    asking = on
    await tick()
    first?.focus()
  }
</script>

{#if asking}
  <div class="line ask" role="group" aria-label="Disconnect {name}?">
    <div class="grow">
      <div class="strong">Disconnect {name}?</div>
      <div class="small muted">Its lamps stop following your sessions. {again}</div>
    </div>
    <button class="btn" bind:this={first} onclick={() => ask(false)}>Keep</button>
    <button class="btn danger" {disabled} onclick={() => ((asking = false), onconfirm())}>Disconnect</button>
  </div>
{:else}
  <button class="btn" bind:this={first} {disabled} aria-label="Disconnect {name}" onclick={() => ask(true)}>Disconnect</button>
{/if}

<style>
  /* A row of its own below the system it belongs to. */
  .ask {
    flex: 1 0 100%;
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }

  .danger {
    border-color: var(--bad);
  }
</style>

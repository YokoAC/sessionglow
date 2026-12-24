<script lang="ts">
  import type { Snippet } from 'svelte'

  let { name, children }: { name: string; children: Snippet } = $props()
  let open = $state(false)
</script>

<div>
  <button class="how" aria-expanded={open} aria-label="How {name} works" onclick={() => (open = !open)}>How it works</button>
  {#if open}<div class="small muted stack">{@render children()}</div>{/if}
</div>

<style>
  /* Quiet text button, as on the Connectors page. */
  .how {
    min-height: 44px;
    padding: 0 8px;
    margin-left: -8px;
    border: 0;
    border-radius: 10px;
    background: none;
    color: var(--muted);
    font: inherit;
    text-decoration: underline;
    text-underline-offset: 3px;
  }

  .how:hover,
  .how[aria-expanded='true'] {
    color: var(--text);
  }
</style>

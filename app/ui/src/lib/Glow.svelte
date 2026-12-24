<script lang="ts">
  // The screen signal: fills a click-through window above everything else.
  import { onMount } from 'svelte'
  import { call, onGlow } from './api'
  import type { Glow } from './types'

  let shown = $state<Glow | null>(null)

  onMount(() => {
    const listening = onGlow((glow) => (shown = glow))
    // The window may have loaded after the state was sent.
    listening.then(() => call<Glow | null>('screen_look')).then((glow) => (shown ??= glow))
    return () => listening.then((stop) => stop())
  })

  const color = $derived(shown?.look.color === 'keep' ? '#ffffff' : (shown?.look.color ?? 'transparent'))
  // Same timings as the lamps (crates/core/src/hue/sink.rs).
  const animation = $derived.by(() => {
    if (!shown) return 'none'
    const { effect, speed } = shown.look
    if (effect === 'pulse') return `sg-pulse ${{ slow: 4, medium: 2.5, fast: 1.5 }[speed]}s ease-in-out infinite`
    if (effect === 'blink') return `sg-blink ${{ slow: 2, medium: 1.2, fast: 0.8 }[speed]}s linear infinite`
    if (effect === 'flash_once') return 'sg-blink 0.5s linear 2'
    return 'none'
  })
</script>

{#if shown}
  <div class={['signal', shown.style]} style:--c={color}>
    <div class="light" style:animation></div>
    <!-- Never by colour alone: the lamp always says its state, the others when it changes. -->
    {#key shown.name}
      <p><span class="dot" style:animation></span>{shown.name[0].toUpperCase() + shown.name.slice(1)}</p>
    {/key}
  </div>
{/if}

<style>
  .signal {
    position: fixed;
    inset: 0;
    overflow: hidden;
  }

  .light {
    position: absolute;
    inset: 0;
  }

  .edge .light {
    box-shadow:
      inset 0 0 0 2px var(--c),
      inset 0 0 22px var(--c),
      inset 0 0 70px color-mix(in srgb, var(--c) 45%, transparent);
  }

  .bar .light {
    height: 4px;
    bottom: auto;
    background: var(--c);
    box-shadow: 0 0 18px 3px var(--c);
  }

  .lamp .light {
    display: none;
  }

  p {
    position: absolute;
    top: 18px;
    left: 50%;
    translate: -50% 0;
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 0;
    padding: 8px 16px 8px 12px;
    border-radius: 999px;
    border: 1px solid color-mix(in srgb, var(--c) 55%, transparent);
    background: rgb(17 19 24 / 0.92);
    color: #e8eaee;
    font-weight: 600;
    animation: note 5s ease forwards;
  }

  .lamp p {
    top: auto;
    left: auto;
    right: 20px;
    bottom: 20px;
    translate: none;
    animation: none;
    box-shadow: 0 0 28px color-mix(in srgb, var(--c) 40%, transparent);
  }

  .dot {
    width: 14px;
    height: 14px;
    border-radius: 50%;
    background: var(--c);
    box-shadow: 0 0 12px var(--c);
  }

  @keyframes note {
    0% {
      opacity: 0;
    }
    6%,
    85% {
      opacity: 1;
    }
    100% {
      opacity: 0;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .light,
    .dot {
      animation: none !important;
    }
  }
</style>

<script lang="ts">
  // A thin bar for long jobs. `value` is 0-100; null while the job can't tell how far it is (a
  // sliding sweep). Screen readers get the percent through role=progressbar.
  let { value = null, label, width = "100%" }: { value?: number | null; label: string; width?: string } = $props();
  const known = $derived(value !== null && Number.isFinite(value));
  const pct = $derived(known ? Math.max(0, Math.min(100, value!)) : 0);
</script>

<div
  class="bar"
  class:unknown={!known}
  style:width
  role="progressbar"
  aria-label={label}
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={known ? Math.round(pct) : undefined}
>
  <div class="fill" style:transform={known ? `scaleX(${pct / 100})` : undefined}></div>
</div>

<style>
  .bar {
    position: relative;
    height: 6px;
    flex: none;
    overflow: hidden;
    border-radius: 99px;
    background: var(--border);
  }
  .fill {
    position: absolute;
    inset: 0;
    border-radius: inherit;
    background: var(--accent-grad);
    transform-origin: left;
    transition: transform var(--dur-slow) var(--ease-out);
  }
  .unknown .fill {
    width: 40%;
    animation: sweep 1.3s ease-in-out infinite;
  }
  @keyframes sweep {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(250%);
    }
  }
  /* No movement: an unknown job shows as a steady, half-lit bar. */
  @media (prefers-reduced-motion: reduce) {
    .unknown .fill {
      width: 100%;
      opacity: 0.45;
      animation: none !important;
    }
  }
</style>

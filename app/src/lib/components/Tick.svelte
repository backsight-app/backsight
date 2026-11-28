<script lang="ts">
  // A green tick that springs in when something worked. Decorative: say what worked in words beside it.
  let { size = 14 }: { size?: number } = $props();
</script>

<svg class="tick" width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
  <circle cx="8" cy="8" r="8" />
  <path d="M4.6 8.3l2.2 2.2 4.6-4.8" />
</svg>

<style>
  .tick {
    flex: none;
    animation: pop-in var(--dur-slow) var(--ease-spring) backwards;
  }
  circle {
    fill: rgb(52 211 153 / 0.18);
  }
  path {
    fill: none;
    stroke: var(--ok);
    stroke-width: 1.8;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>

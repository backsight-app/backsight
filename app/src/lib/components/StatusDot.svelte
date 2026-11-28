<script lang="ts" module>
  /** idle: grey · working: violet, pulsing · ok: green · armed: green, a slow ring (Instant Replay on)
   * · live: red, pulsing (recording) · warn: amber · problem: red. */
  export type DotState = "idle" | "working" | "ok" | "armed" | "live" | "warn" | "problem";
</script>

<script lang="ts">
  // Decorative: the words beside it say the state, so colour and motion are never the only sign.
  let { state, size = 7 }: { state: DotState; size?: number } = $props();
</script>

<span class="dot {state}" style:--size={`${size}px`} aria-hidden="true"></span>

<style>
  .dot {
    position: relative;
    display: inline-block;
    flex: none;
    width: var(--size);
    height: var(--size);
    border-radius: 50%;
    background: var(--c, var(--text-faint));
    transition: background var(--dur) var(--ease-out);
  }
  /* The ring is its own layer: only its scale and opacity change. */
  .dot::after {
    content: "";
    position: absolute;
    inset: 0;
    border-radius: 50%;
    background: var(--c);
    opacity: 0;
  }
  .working {
    --c: var(--accent);
  }
  .ok,
  .armed {
    --c: var(--ok);
  }
  .live,
  .problem {
    --c: var(--rec);
  }
  .warn {
    --c: var(--warn);
  }
  .working::after {
    animation: ring 1.1s var(--ease-out) infinite;
  }
  .armed::after {
    animation: ring 2.4s var(--ease-out) infinite;
  }
  .live::after {
    animation: ring 1.4s var(--ease-out) infinite;
  }
  @keyframes ring {
    0% {
      opacity: 0.55;
      transform: scale(1);
    }
    100% {
      opacity: 0;
      transform: scale(2.6);
    }
  }
  /* A state change lands with a tiny bump. */
  .ok,
  .problem,
  .warn {
    animation: bump var(--dur-slow) var(--ease-spring);
  }
  @keyframes bump {
    from {
      transform: scale(0.5);
    }
  }
</style>

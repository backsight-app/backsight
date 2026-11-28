<script lang="ts">
  // A number that glides to its new value instead of jumping. Steps of `step` or less (a timer's
  // next second) land at once, so a ticking clock costs nothing between ticks. Screen readers get
  // only the final value.
  import { untrack } from "svelte";
  import { Tween } from "svelte/motion";
  import { cubicOut } from "svelte/easing";
  import { DUR_SLOW, still } from "../motion";

  let {
    value,
    format = (n: number) => String(Math.round(n)),
    step = 0,
    from = 0,
    duration = DUR_SLOW * 2,
  }: { value: number; format?: (n: number) => string; step?: number; from?: number; duration?: number } = $props();

  // Starts at `from` once, so a page opening counts up to what's there.
  // svelte-ignore state_referenced_locally
  const shown = new Tween(from, { easing: cubicOut });
  $effect(() => {
    // `target` untracked: setting it would otherwise rerun this at once and cancel the glide.
    const jump = Math.abs(value - untrack(() => shown.target)) <= step;
    void shown.set(value, { duration: still() || jump ? 0 : duration });
  });
</script>

<span aria-hidden="true">{format(shown.current)}</span><span class="sr-only">{format(value)}</span>

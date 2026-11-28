// Svelte transitions with Backsight's motion tokens (app.css `--dur*`, `--ease-*`). Windows'
// "Animation effects" off (prefers-reduced-motion) makes every one of them instant: the change
// still happens, it just doesn't move.
import { prefersReducedMotion } from "svelte/motion";
import { fade, fly, scale } from "svelte/transition";
import { backOut, cubicOut } from "svelte/easing";

export const DUR_FAST = 120;
export const DUR = 180;
export const DUR_SLOW = 250;

/** True when Windows asks for no animation. */
export const still = () => prefersReducedMotion.current;
const ms = (d: number) => (still() ? 0 : d);

/** Slides up into place (notices, pop-ups); out, it fades down. */
export const rise = (node: Element, { y = 8, delay = 0, duration = DUR_SLOW } = {}) =>
  fly(node, { y, delay: ms(delay), duration: ms(duration), easing: cubicOut });

/** A small spring in from slightly smaller (ticks, finished jobs, the celebration). */
export const pop = (node: Element, { delay = 0, duration = DUR_SLOW } = {}) =>
  scale(node, { start: 0.9, delay: ms(delay), duration: ms(duration), easing: backOut });

/** A plain quick fade. */
export const fadeQuick = (node: Element, { duration = DUR } = {}) => fade(node, { duration: ms(duration) });

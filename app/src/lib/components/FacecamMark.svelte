<script lang="ts">
  // The sheet's webcam line: the box remembered for this video's game, and marking it on a still.
  import { onMount } from "svelte";
  import { glossary } from "../content";
  import { facecamFor, setFacecam, videoStill, type Facecam } from "../facecam";

  let { path, shape }: { path: string; shape: string } = $props();

  const term = glossary["shorts-facecam"];
  // Where a new box starts: the bottom-right corner, where webcams often are.
  const START: Facecam = { x: 0.7, y: 0.64, w: 0.28, h: 0.34 };
  // The engine refuses a box under about 16 pixels of a 1080p picture.
  const SMALLEST = 0.02;
  const STEP = 0.01;

  let game = $state("");
  let saved = $state<Facecam | null>(null);
  let marking = $state(false);
  let still = $state<string | null>(null);
  let box = $state<Facecam>(START);
  let error = $state("");
  let area = $state<HTMLDivElement>();
  // The still's own shape, so the box is drawn on the picture undistorted.
  let ratio = $state("16 / 9");
  let from: { x: number; y: number } | null = null;
  // The box before a drag: a click, or a drag too small to be a box, puts it back.
  let before: Facecam = START;

  onMount(() => {
    void facecamFor(path).then(
      (f) => ((game = f.game), (saved = f.facecam)),
      (e) => (error = String(e)),
    );
    return () => {
      if (still) URL.revokeObjectURL(still);
    };
  });

  async function mark() {
    error = "";
    box = saved ?? START;
    marking = true;
    if (!still) still = await videoStill(path).catch((e) => ((error = String(e)), null));
  }

  const clamp = (v: number) => Math.min(1, Math.max(0, v));
  function at(e: PointerEvent) {
    const r = area!.getBoundingClientRect();
    return { x: clamp((e.clientX - r.left) / r.width), y: clamp((e.clientY - r.top) / r.height) };
  }
  function down(e: PointerEvent) {
    area?.setPointerCapture(e.pointerId);
    from = at(e);
    before = box;
  }
  function move(e: PointerEvent) {
    if (!from) return;
    const p = at(e);
    if (Math.abs(p.x - from.x) < SMALLEST && Math.abs(p.y - from.y) < SMALLEST) return;
    box = { x: Math.min(from.x, p.x), y: Math.min(from.y, p.y), w: Math.abs(p.x - from.x), h: Math.abs(p.y - from.y) };
  }
  function end() {
    if (from && (box.w < SMALLEST || box.h < SMALLEST)) box = before;
    from = null;
  }
  // Arrow keys move the box, Shift+arrow changes its size.
  function keys(e: KeyboardEvent) {
    const d = ({ ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] } as Record<string, number[]>)[e.key];
    if (!d) return;
    e.preventDefault();
    const [dx, dy] = d.map((v) => v * STEP);
    if (e.shiftKey) box = { ...box, w: Math.max(SMALLEST, Math.min(box.w + dx, 1 - box.x)), h: Math.max(SMALLEST, Math.min(box.h + dy, 1 - box.y)) };
    else box = { ...box, x: clamp(Math.min(box.x + dx, 1 - box.w)), y: clamp(Math.min(box.y + dy, 1 - box.h)) };
  }

  async function save(f: Facecam | null) {
    error = "";
    try {
      await setFacecam(path, f);
      saved = f;
      marking = false;
    } catch (e) {
      error = String(e);
    }
  }
  const percent = (v: number) => `${Math.round(v * 100)} %`;
  const css = (v: number) => `${v * 100}%`;
  const small = $derived(box.w < SMALLEST || box.h < SMALLEST);
</script>

<div class="facecam">
  <span>{term.term}{game ? ` (${game})` : ""}: {saved ? "marked" : "not marked"}</span>
  {#if !marking}
    <button type="button" class="link" onclick={mark}>{saved ? "Change…" : "Mark…"}</button>
    {#if saved}<button type="button" class="link" onclick={() => save(null)}>Clear</button>{/if}
  {/if}
  <span class="faint">{saved && shape !== "9:16" ? "Only tall shorts put it on top." : term.short}</span>
</div>
{#if error}<p role="alert">{error}</p>{/if}
{#if marking}
  <div class="marking">
    <p class="faint">Drag a box around your webcam. It's kept for every video of {game || "this game"}. Arrow keys move the box, Shift+arrow changes its size.</p>
    <div
      class="still"
      style:aspect-ratio={ratio}
      bind:this={area}
      role="slider"
      tabindex="0"
      aria-label="Webcam box"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(box.x * 100)}
      aria-valuetext={`${percent(box.x)} from the left, ${percent(box.y)} from the top, ${percent(box.w)} wide, ${percent(box.h)} tall`}
      onpointerdown={down}
      onpointermove={move}
      onpointerup={end}
      onpointercancel={end}
      onkeydown={keys}
    >
      {#if still}<img src={still} alt="" draggable="false" onload={(e) => { const i = e.currentTarget as HTMLImageElement; ratio = `${i.naturalWidth} / ${i.naturalHeight}`; }} />{/if}
      <div class="box" style:left={css(box.x)} style:top={css(box.y)} style:width={css(box.w)} style:height={css(box.h)}></div>
    </div>
    <div class="actions">
      <button type="button" class="btn" onclick={() => (marking = false)}>Cancel</button>
      <button type="button" class="btn primary" disabled={small} onclick={() => save($state.snapshot(box))}>Save box</button>
    </div>
  </div>
{/if}

<style>
  .facecam {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 8px;
    margin-bottom: 8px;
    font-size: 13px;
  }
  .faint {
    color: var(--text-faint);
    font-size: 13px;
  }
  .link {
    border: 0;
    padding: 0;
    background: none;
    color: var(--accent-2);
    cursor: pointer;
  }
  .marking {
    display: grid;
    gap: 8px;
    margin-bottom: 12px;
  }
  .still {
    position: relative;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    overflow: hidden;
    cursor: crosshair;
    touch-action: none;
    user-select: none;
  }
  .still:focus-visible {
    outline: 2px solid var(--accent);
  }
  .still img {
    width: 100%;
    height: 100%;
    object-fit: fill;
    display: block;
    pointer-events: none;
  }
  .box {
    position: absolute;
    border: 2px solid var(--accent);
    background: rgb(255 255 255 / 0.12);
    pointer-events: none;
  }
  .actions {
    display: flex;
    gap: 8px;
    justify-content: flex-end;
  }
</style>

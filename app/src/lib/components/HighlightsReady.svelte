<script lang="ts">
  // "6 highlights ready · Pick": pop-ups can't be clicked (ADR 0010), so found highlights wait here.
  // A search still running shows as a small live chip; clicking it opens its window again.
  import { onMount } from "svelte";
  import Icon from "./Icon.svelte";
  import StatusDot from "./StatusDot.svelte";
  import ProgressBar from "./ProgressBar.svelte";
  import CountUp from "./CountUp.svelte";
  import { fileTitle, highlightsReady, highlightsRunning, onHighlightsChanged, stageText, type Ready, type Running } from "../highlights.svelte";

  let { pick }: { pick: (path: string) => void } = $props();

  let ready = $state.raw<Ready[]>([]);
  let running = $state.raw<Running[]>([]);
  const refresh = () => {
    void highlightsReady().then((r) => (ready = r), () => {});
    void highlightsRunning().then((r) => (running = r), () => {});
  };

  onMount(() => {
    refresh();
    return onHighlightsChanged(refresh);
  });
</script>

{#if running.length}
  <div class="chips">
    {#each running as r (r.path)}
      {@const s = r.status}
      {@const live = s.state === "finding" ? s.live : null}
      {@const progress = s.state === "finding" ? (s.progress ?? null) : null}
      <button type="button" class="chip" title={live?.line ?? "Waiting its turn"} aria-label={`Finding highlights in ${fileTitle(r.path)}: ${live ? stageText[live.stage] : "waiting its turn"}. Open`}
        onclick={() => pick(r.path)}>
        <StatusDot state={s.state === "waiting" ? "idle" : live?.slow ? "warn" : "working"} />
        <span class="what"><strong>{fileTitle(r.path)}</strong> · {live ? stageText[live.stage] : s.state === "waiting" ? "Waiting its turn" : "Finding highlights"}</span>
        {#if progress != null}
          <ProgressBar value={progress} label={`Finding highlights in ${fileTitle(r.path)}`} width="48px" />
          <span class="pct"><CountUp value={progress} format={(n) => `${Math.round(n)} %`} /></span>
        {/if}
      </button>
    {/each}
  </div>
{/if}

{#each ready as r (r.path)}
  <div class="notice ready" role="status">
    <Icon name="bulb" size={16} />
    <span class="grow"><strong>{r.count} {r.count === 1 ? "highlight" : "highlights"} ready</strong> in {fileTitle(r.path)}.</span>
    <button type="button" class="btn primary" aria-label={`Pick highlights in ${fileTitle(r.path)}`} onclick={() => { ready = ready.filter((x) => x !== r); pick(r.path); }}>Pick</button>
  </div>
{/each}

<style>
  .ready {
    align-items: center;
    border-color: rgb(163 149 255 / 0.35);
    background: var(--accent-soft);
    color: var(--text);
  }
  .ready :global(svg) {
    color: var(--accent);
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-bottom: 10px;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    max-width: 100%;
    padding: 4px 10px;
    border: 1px solid var(--border);
    border-radius: 99px;
    background: var(--bg-elev);
    color: var(--text-dim);
    font-size: 12px;
    cursor: pointer;
    transition: border-color var(--dur) var(--ease-out);
  }
  .chip:hover {
    border-color: var(--border-strong);
  }
  .chip:focus-visible {
    outline: 2px solid var(--accent);
  }
  .what {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .what strong {
    color: var(--text);
    font-weight: 600;
  }
  .pct {
    font-variant-numeric: tabular-nums;
  }
</style>

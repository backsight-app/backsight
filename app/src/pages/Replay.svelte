<script lang="ts">
  import Icon from "../lib/components/Icon.svelte";
  import Kbd from "../lib/components/Kbd.svelte";
  import Row from "../lib/components/Row.svelte";
  import Select from "../lib/components/Select.svelte";
  import Toggle from "../lib/components/Toggle.svelte";
  import CountUp from "../lib/components/CountUp.svelte";
  import StatusDot from "../lib/components/StatusDot.svelte";
  import { isTauri } from "@tauri-apps/api/core";
  import { formatClock } from "../lib/library";
  import { live } from "../lib/live.svelte";
  import { catalog, estimateKbps, formatDuration, megabytes } from "../lib/content";
  import { app } from "../lib/settings.svelte";

  const r = $derived(app.settings.replay);
  const rate = $derived(estimateKbps(app.settings));
  const ram = $derived(rate.video === null ? null : megabytes(rate.video + rate.audio, r.length_seconds));
  // Armed: the engine says the rewind is running (in preview, the switch stands in for it).
  const armed = $derived(live.status ? live.status.state === "on" : !isTauri() && r.enabled);
  const held = $derived(live.status?.state === "on" ? Math.min(r.length_seconds, Math.floor(live.status.buffer_seconds)) : null);
</script>

<div class="stack">
  <section class="card replay" class:armed>
    <Row term="instant-replay">
      <span class="state" role="status">
        {#if armed}<StatusDot state="armed" />{#if held !== null}Holding <span aria-live="off"><CountUp value={held} step={1} format={(n) => formatClock(Math.round(n) * 1000)} /></span>{:else}On{/if}
        {:else if live.status?.state === "failed"}<StatusDot state="problem" />Problem: see Home
        {:else}<StatusDot state="idle" />Off{/if}
      </span>
      <Toggle label="Instant Replay" checked={r.enabled} onchange={(v) => (r.enabled = v)} />
    </Row>
    <Row term="replay-length">
      <input
        type="range"
        min={catalog.limits.replayLength.min}
        max={catalog.limits.replayLength.max}
        step={catalog.limits.replayLength.step}
        value={r.length_seconds}
        aria-label="Replay length"
        aria-valuetext={formatDuration(r.length_seconds)}
        oninput={(e) => (r.length_seconds = Number(e.currentTarget.value))}
      />
      <span class="value">{formatDuration(r.length_seconds)}</span>
    </Row>
    <Row term="clip-shape">
      <Select name="clip-shape" label="Clip shape" value={r.clip_shape} choices={catalog.clipShapes} onchange={(x) => (r.clip_shape = x)} />
    </Row>
    {#if r.clip_shape !== "wide"}
      <Row term="tall-shape">
        <Select name="tall-shape" label="Phone clip shape" value={r.tall_shape} choices={catalog.tallShapes} onchange={(x) => (r.tall_shape = x)} />
      </Row>
    {/if}
  </section>

  <section class="meter">
    <Icon name="memory" size={26} />
    <div>
      {#if ram === null}
        <strong>Memory use depends on the scene</strong>
        <p>Constant-quality mode has no fixed bitrate, so busy scenes use more RAM. Backsight caps it so your PC never runs short.</p>
      {:else}
        <strong>≈ {ram} MB of RAM while Instant Replay is on</strong>
        <p>{formatDuration(r.length_seconds)} at {(rate.video! / 1000).toFixed(1)} Mbps video + {rate.audio} kbps audio. Lower the bitrate or length to use less.</p>
      {/if}
    </div>
  </section>

  <section class="card">
    <header><h2>Hotkeys</h2><a class="link" href="#hotkeys" aria-label="Change hotkeys">Change</a></header>
    <div class="keys">
      <span>Save the replay</span><Kbd combo={app.settings.hotkeys["save-replay"]} />
      <span>Turn Instant Replay on or off</span><Kbd combo={app.settings.hotkeys["toggle-replay"]} />
    </div>
  </section>
</div>

<style>
  /* Armed: the card's edge glows softly while the rewind runs. */
  .replay {
    position: relative;
  }
  .replay::after {
    content: "";
    position: absolute;
    inset: -1px;
    border-radius: inherit;
    box-shadow: 0 0 0 1px rgb(52 211 153 / 0.28), 0 0 32px rgb(52 211 153 / 0.08);
    opacity: 0;
    pointer-events: none;
    transition: opacity var(--dur-slow) var(--ease-out);
  }
  .replay.armed::after {
    opacity: 1;
  }
  .state {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font-size: 12.5px;
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .armed .state {
    color: var(--ok);
  }
  .value {
    min-width: 72px;
    text-align: right;
    font-variant-numeric: tabular-nums;
    font-weight: 600;
  }
  .meter {
    display: flex;
    gap: 16px;
    align-items: flex-start;
    padding: 18px 22px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: linear-gradient(180deg, #15161d, #101117);
  }
  .meter :global(svg) {
    color: var(--accent-2);
  }
  .meter p {
    margin-top: 3px;
    font-size: 13px;
    color: var(--text-dim);
  }
  .keys {
    display: grid;
    grid-template-columns: 1fr auto;
    align-items: center;
    gap: 12px;
    padding: 6px 0 16px;
    color: var(--text-dim);
  }
  .link {
    font-size: 13px;
    color: var(--accent-2);
    text-decoration: none;
  }
</style>

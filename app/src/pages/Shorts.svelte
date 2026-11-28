<script lang="ts">
  import Icon from "../lib/components/Icon.svelte";
  import Row from "../lib/components/Row.svelte";
  import Toggle from "../lib/components/Toggle.svelte";
  import HighlightsReady from "../lib/components/HighlightsReady.svelte";
  import AiColumns from "../lib/components/AiColumns.svelte";
  import AiHelper from "../lib/components/AiHelper.svelte";
  import CaptionStyles from "../lib/components/CaptionStyles.svelte";
  import { catalog, formatDuration, glossary } from "../lib/content";
  import { captionsReady, isShort, pick } from "../lib/highlights.svelte";
  import { feed } from "../lib/feed.svelte";
  import { app } from "../lib/settings.svelte";

  const sh = $derived(app.settings.shorts);
  const box = glossary["shorts-without-ai"];
  const tip = glossary["shorts-separate-tracks"];
  const tipShown = $derived(app.settings.audio.microphone && !app.settings.audio.separate_tracks);
  const limit = catalog.limits.shortLength;
  const music = glossary["shorts-music-claims"];
  // Captions need the speech download (Audio page); until switched here they follow Audio's Captions.
  let canCaption = $state(false);
  void captionsReady().then((r) => (canCaption = r), () => {});
  const captionsOn = $derived(sh.captions ?? app.settings.audio.captions);
  // No short made yet: one clear next step at the top.
  const noShorts = $derived(!!feed.lib && !feed.lib.items.some((i) => isShort(i.name)));
  const hasVideo = $derived(!!feed.lib?.items.some((i) => i.kind === "video"));
</script>

<div class="stack">
  <HighlightsReady pick={(path) => { pick.path = path; location.hash = "library"; }} />

  {#if noShorts}
    <section class="empty">
      <span class="empty-icon"><Icon name="bulb" size={20} /></span>
      <div class="grow">
        <h2>No shorts yet</h2>
        <p class="dim">
          {hasVideo
            ? "Pick a recording in the Library and choose Find highlights. Your shorts land there too."
            : "Record a game first (or save a long clip). Then Backsight can find its best moments."}
        </p>
      </div>
      {#if hasVideo}<a class="btn primary" href="#library">Open Library</a>{/if}
    </section>
  {/if}

  <section class="box" aria-labelledby="without-ai">
    <h2 id="without-ai">{box.eli5.split(". ").pop()}</h2>
    <AiColumns />
    <p class="dim">To start, open a recording's menu in the <a href="#library">Library</a> and choose <strong>Find highlights</strong>.</p>
  </section>

  <section class="card">
    <Row term="shorts-after-recording">
      <Toggle label="Find highlights after each recording" checked={sh.after_recording} onchange={(v) => (sh.after_recording = v)} />
    </Row>
    <Row term="shorts-length">
      <input
        type="range"
        min={limit.min}
        max={limit.max}
        step={limit.step}
        value={sh.length_s}
        aria-label="Highlight length"
        aria-valuetext={formatDuration(sh.length_s)}
        oninput={(e) => (sh.length_s = Number(e.currentTarget.value))}
      />
      <span class="value">{formatDuration(sh.length_s)}</span>
    </Row>
    <Row term="shorts-captions" note={canCaption ? "" : "Download captions on the Audio page first."}>
      <Toggle label="Captions in shorts" checked={canCaption && captionsOn} disabled={!canCaption} onchange={(v) => (sh.captions = v)} />
    </Row>
    <Row term="shorts-caption-style" />
    <CaptionStyles value={sh.caption_style} onchange={(v) => (sh.caption_style = v)} />
    <Row term="shorts-title-on-screen">
      <Toggle label="Title on screen" checked={sh.title_on_screen} onchange={(v) => (sh.title_on_screen = v)} />
    </Row>
  </section>

  <!-- Phase 4: framing (ADR 0021). -->
  <section class="card" aria-label="Framing">
    <Row term="shorts-follow-action">
      <Toggle label="Follow the action" checked={sh.follow_action} onchange={(v) => (sh.follow_action = v)} />
    </Row>
  </section>

  {#if tipShown}
    <div class="notice info" role="note">
      <Icon name="info" size={16} />
      <span><strong>{tip.term}.</strong> {tip.eli5} <a href="#audio">Open Audio</a></span>
    </div>
  {/if}

  <div class="notice info" role="note">
    <Icon name="info" size={16} />
    <span><strong>{music.term}.</strong> {music.eli5}</span>
  </div>

  <AiHelper />

</div>

<style>
  .empty {
    display: flex;
    align-items: center;
    gap: 16px;
    padding: 16px 20px;
    border-radius: var(--radius);
    border: 1px dashed var(--border-strong);
  }
  .empty h2 {
    margin-bottom: 3px;
    font-size: 15px;
  }
  .empty-icon {
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    flex: none;
    border-radius: 50%;
    background: var(--accent-soft);
    color: var(--accent);
  }
  .grow {
    flex: 1;
  }
  .box {
    padding: 18px 22px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    display: grid;
    gap: 6px;
  }
  .box h2 {
    font-size: 15px;
  }
  .dim {
    font-size: 13px;
    color: var(--text-dim);
  }
  .value {
    min-width: 72px;
    text-align: right;
    font-variant-numeric: tabular-nums;
    font-weight: 600;
  }
</style>

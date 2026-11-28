<script lang="ts">
  // The caption styles of shorts as small phone pictures, each playing a few words the way that
  // style draws them. Sizes, colours and places come from the same `look` the engine draws with
  // (content/encoders.json, burn.rs), so the preview is what the short gets.
  import { catalog, glossary } from "../content";

  let { value, onchange }: { value: string; onchange: (v: string) => void } = $props();

  type Look = {
    size: number; weight: number; upper: boolean; fill: string; outline?: string; outlineWidth?: number;
    active?: string; activeBox?: string; box?: string; bottom: number;
  };
  type Style = { value: string; label: string; glossary: string; hint?: string; look: Look };
  const styles: Style[] = catalog.captionStyles;

  // A few words at a time, as shorts show them; one word lights up after another.
  const groups = [["Did", "you", "see"], ["that", "jump?"], ["No", "way!"]];
  const steps = groups.flatMap((g, i) => g.map((_, w) => [i, w] as const));
  let step = $state(0);
  $effect(() => {
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const timer = setInterval(() => (step = (step + 1) % steps.length), 420);
    return () => clearInterval(timer);
  });
  const [group, lit] = $derived(steps[step]);

  // Direct2D draws the outline as the text moved its width all around, so the stroke is twice it.
  const css = (l: Look) =>
    [
      `font-size:${l.size * 100}cqw`,
      `font-weight:${l.weight}`,
      `color:${l.fill}`,
      `bottom:${(1 - l.bottom) * 100}%`,
      l.upper ? "text-transform:uppercase" : "",
      l.outline && l.outlineWidth ? `-webkit-text-stroke:${2 * l.outlineWidth}em ${l.outline}` : "",
    ].join(";");
</script>

<div class="wrap"><div class="styles" role="radiogroup" aria-label="Caption style">
  {#each styles as s (s.value)}
    {@const l = s.look}
    <button
      type="button"
      role="radio"
      aria-checked={value === s.value}
      aria-label={s.label}
      class:on={value === s.value}
      title={glossary[s.glossary]?.eli5}
      onclick={() => onchange(s.value)}
    >
      <span class="phone" aria-hidden="true">
        <span class="caption" style={css(l)}>
          <span class="line" style={l.box ? `background:${l.box}` : ""}>
            {#each groups[group] as word, i}
              {#if i > 0}{" "}{/if}<span
                class="word"
                style={i === lit
                  ? `${l.active ? `color:${l.active};` : ""}${l.activeBox ? `background:${l.activeBox};` : ""}`
                  : ""}>{word}</span>
            {/each}
          </span>
        </span>
      </span>
      <span class="name">{s.label}{#if s.hint}<span class="hint">{s.hint}</span>{/if}</span>
      <span class="short">{glossary[s.glossary]?.short}</span>
    </button>
  {/each}
</div></div>

<style>
  .wrap {
    container-type: inline-size;
  }
  .styles {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
    padding: 4px 0 14px;
  }
  @container (min-width: 760px) {
    .styles {
      grid-template-columns: repeat(4, minmax(0, 1fr));
    }
  }
  button {
    display: grid;
    gap: 6px;
    justify-items: center;
    text-align: center;
    padding: 10px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: none;
    color: inherit;
    cursor: pointer;
  }
  button:hover {
    border-color: var(--text-dim);
  }
  button.on {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .phone {
    position: relative;
    width: 100%;
    max-width: 160px;
    aspect-ratio: 9 / 16;
    border-radius: 10px;
    overflow: hidden;
    container-type: inline-size;
    /* A stand-in for a game's picture. */
    background:
      radial-gradient(circle at 70% 30%, rgb(255 200 120 / 0.55), transparent 40%),
      linear-gradient(165deg, #23466b, #5b3a78 55%, #b5643a);
  }
  .caption {
    position: absolute;
    left: 5%;
    right: 5%;
    text-align: center;
    font-family: "Segoe UI", system-ui, sans-serif;
    line-height: 1.33;
    paint-order: stroke fill;
  }
  .line {
    padding: 0 0.25em;
    border-radius: 0.12em;
    box-decoration-break: clone;
    -webkit-box-decoration-break: clone;
  }
  .word {
    padding: 0 0.12em;
    margin: 0 -0.12em;
    border-radius: 0.15em;
  }
  .name {
    font-weight: 600;
    font-size: 13px;
  }
  .hint {
    margin-left: 6px;
    font-size: 11px;
    font-weight: 500;
    color: var(--accent);
  }
  .short {
    font-size: 12px;
    color: var(--text-dim);
  }
</style>

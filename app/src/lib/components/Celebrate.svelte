<script lang="ts">
  // A one-time "well done" for the first video saved and the first short made. Remembered in this
  // window's storage; a Library that already holds one the very first time this runs counts as
  // shown, so nobody is congratulated on their hundredth clip.
  import { feed } from "../feed.svelte";
  import { isShort } from "../highlights.svelte";
  import { firsts, type Kind } from "../celebrate";
  import { pop } from "../motion";
  import Tick from "./Tick.svelte";

  const KEY = "backsight.celebrated";
  const TEXT: Record<Kind, { title: string; next: string; href: string; link: string }> = {
    clip: { title: "Your first clip is saved.", next: "Nice one. It's waiting in your", href: "#library", link: "Library" },
    short: { title: "Your first short is ready.", next: "Find it in your", href: "#library", link: "Library" },
  };

  // `null`: never run in this window's storage (or it can't be read): what the Library holds then
  // counts as shown.
  function read(): Record<string, boolean> | null {
    try {
      const saved = localStorage.getItem(KEY);
      return saved === null ? null : (JSON.parse(saved) ?? {});
    } catch {
      return null;
    }
  }
  function save() {
    try {
      localStorage.setItem(KEY, JSON.stringify(shown));
    } catch {}
  }
  // Up for 7 s of the window being seen, not while it's hidden behind the game.
  function hideLater() {
    clearTimeout(hide);
    if (!document.hidden) {
      hide = setTimeout(() => (showing = null), 7000);
      return;
    }
    document.addEventListener("visibilitychange", hideLater, { once: true });
  }

  const stored = read();
  const shown: Record<string, boolean> = stored ?? {};
  let showing = $state<Kind | null>(null);
  let first = stored === null;
  let hide: ReturnType<typeof setTimeout> | undefined;

  $effect(() => {
    const items = feed.lib?.items;
    if (!items) return;
    const kinds = firsts(items, shown, isShort);
    for (const kind of kinds) {
      shown[kind] = true;
      if (!first) {
        showing = kind;
        hideLater();
      }
    }
    if (first || kinds.length) save(); // the first run saves even nothing, so a later clip is new
    first = false;
  });
  $effect(() => () => {
    clearTimeout(hide);
    document.removeEventListener("visibilitychange", hideLater);
  });
</script>

{#if showing}
  {@const t = TEXT[showing]}
  <div class="celebrate" role="status" transition:pop>
    <span class="burst" aria-hidden="true">
      {#each { length: 8 } as _, i}<i style:--a={`${i * 45}deg`}></i>{/each}
      <Tick size={22} />
    </span>
    <span class="text">
      <strong>{t.title}</strong>
      <span>{t.next} <a href={t.href} onclick={() => (showing = null)}>{t.link}</a>.</span>
    </span>
    <button type="button" class="close" aria-label="Close" onclick={() => (showing = null)}>×</button>
  </div>
{/if}

<style>
  .celebrate {
    /* Above Home's "Saved" card, which shows at the same moment. */
    position: fixed;
    right: 24px;
    bottom: 96px;
    z-index: 20;
    display: flex;
    align-items: center;
    gap: 14px;
    max-width: 340px;
    padding: 12px 12px 12px 16px;
    border-radius: 14px;
    border: 1px solid rgb(163 149 255 / 0.35);
    background: var(--bg-pop);
    box-shadow: var(--shadow), 0 0 40px var(--accent-glow);
    font-size: 13px;
  }
  .text {
    display: grid;
    gap: 2px;
  }
  .text span {
    color: var(--text-dim);
  }
  a {
    color: var(--accent);
  }
  .burst {
    position: relative;
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
  }
  /* Eight sparks fly out once from behind the tick. */
  .burst i {
    position: absolute;
    left: 50%;
    top: 50%;
    width: 4px;
    height: 4px;
    margin: -2px;
    border-radius: 50%;
    background: var(--accent);
    opacity: 0;
    rotate: var(--a);
    animation: spark 700ms var(--ease-out) 120ms;
  }
  .burst i:nth-child(even) {
    background: var(--ok);
  }
  @keyframes spark {
    from {
      opacity: 1;
      transform: translateY(0) scale(1);
    }
    to {
      opacity: 0;
      transform: translateY(-20px) scale(0.4);
    }
  }
  .close {
    width: 28px;
    height: 28px;
    border: none;
    border-radius: 8px;
    background: transparent;
    color: var(--text-faint);
    font-size: 18px;
    cursor: pointer;
  }
  .close:hover {
    background: var(--bg-hover);
    color: var(--text);
  }
</style>

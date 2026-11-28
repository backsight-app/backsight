<script lang="ts">
  // The two columns of glossary `shorts-without-ai` and `shorts-ai`, side by side: on the Shorts
  // page and again on the consent screen.
  import { glossary } from "../content";

  const without = glossary["shorts-without-ai"];
  const extra = glossary["shorts-ai"];
</script>

<div class="columns">
  <div>
    <h3>{without.term} <span class="dim">· {without.short}</span></h3>
    <ul>{#each without.pros ?? [] as line}<li>{line}</li>{/each}</ul>
  </div>
  <div>
    <h3>{extra.term}</h3>
    <ul>{#each extra.pros ?? [] as line}<li>{line}</li>{/each}</ul>
  </div>
</div>
<p class="dim">{extra.eli5}</p>

<style>
  .columns {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 16px;
  }
  h3 {
    font-size: 14px;
    margin-bottom: 4px;
  }
  ul {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
    display: grid;
    gap: 3px;
  }
  .dim {
    font-size: 13px;
    font-weight: 400;
    color: var(--text-dim);
  }
</style>

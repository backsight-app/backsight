# 0023. Pick the local AI model by how it fits the graphics card

- **Status:** Accepted
- **Date:** 2026-11-24

## Context

The AI helper's "Best available" took the first preferred model by name, so with `qwen3:4b` and `qwen3:8b` both downloaded it silently used the small one. On a test laptop with a 4 GB card the small one was 6 times faster but found 1 moment instead of 10. A model that doesn't fit in the graphics card's memory runs partly on the processor, several times slower, and Ollama only tells how much fit after loading it, which takes up to half a minute. A game running at the same time uses some of the card.

## Decision

Backsight estimates, without loading anything, how much memory each installed Ollama model needs (its size from `/api/tags`, its shape from `/api/show`, the text it is told to read) and compares that with the biggest graphics card's memory, less what every program uses right now (the "GPU Adapter Memory" performance counter) and Ollama's own reserve. "Fast" means it fits with a tenth of the card left free. "Best available" is, of the models that are Fast, a preferred one (`content/ai-providers.json`) then the smartest (most parameters); else the same of those that just fit; else, of those that spill, a preferred one, then the one with most of it on the card, then the smarter (a coding model estimated a few points higher than a measured qwen3:4b otherwise won on a test laptop and found nothing). What Ollama really did when a model was used or tested is remembered per model and wins over the estimate. The text a model reads is never cut to make it fit: Ollama would drop the start of the question, including its instructions, or leave no room for the answer. A model whose text doesn't fit runs partly on the processor and is rated so. Models are rated for the text a 20-minute piece usually needs (16,384 tokens, or less when the model reads less), and Test loads them with that much room, so what Ollama does with it compares with the estimate.

Ollama's memory-saving settings (flash attention, an 8-bit cache) are server environment variables. Backsight offers them behind a button that explains and asks first, writes them as the user's own environment variables, and removes exactly those values on undo. It never restarts Ollama itself: the user quits it from its tray icon and starts it again.

## Alternatives considered

| Option | Why not |
| --- | --- |
| Load each model and read `/api/ps` | Half a minute or more per model, and it pushes out the model in use |
| DXGI `QueryVideoMemoryInfo` for memory in use | Counts only Backsight's own use, not a game's |
| Rank by speed alone | The fastest model found 1 moment in 10; quality has to come first when it fits |
| Set Ollama's variables silently, or restart Ollama | Changes another program's settings without asking; a restart drops a model another app may be using |
| Ask Ollama for its cache type | Its API doesn't report it; the setting is read back instead |

## Consequences

- The estimate is calibrated on two models on one laptop (within 3 %); other families may be further off until measured once, which then replaces the estimate.
- A model that only fits with less text spills on small cards instead of reading less. Splitting the video into shorter pieces sized to the card is the upgrade if small cards are seen to spill.
- The memory-saving variables stay in the user's environment until undone; uninstalling Backsight doesn't remove them (they belong to Ollama's setup), which the button's text says.

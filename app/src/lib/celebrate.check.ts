// Self-check for celebrate.ts. The app has no test runner, so run it directly:
//   node --experimental-strip-types src/lib/celebrate.check.ts   (from app/)
import assert from "node:assert/strict";
import { firsts } from "./celebrate.ts";

// Mirrors highlights.svelte.ts `isShort`.
const isShort = (name: string) => /. \(short\)( \(\d+\))?\.mp4$/i.test(name);
const clip = { kind: "video", name: "Valorant 2026-11-23.mp4" };
const short = { kind: "video", name: "Clutch (short).mp4" };
const shot = { kind: "screenshot", name: "Valorant.png" };

assert.deepEqual(firsts([], {}, isShort), []);
// A screenshot is neither.
assert.deepEqual(firsts([shot], {}, isShort), []);
// A short alone isn't a first clip.
assert.deepEqual(firsts([short], {}, isShort), ["short"]);
assert.deepEqual(firsts([clip, short], {}, isShort), ["clip", "short"]);
// Each is celebrated once.
assert.deepEqual(firsts([clip, short], { clip: true }, isShort), ["short"]);
assert.deepEqual(firsts([clip, short], { clip: true, short: true }, isShort), []);
console.log("celebrate.check: ok");

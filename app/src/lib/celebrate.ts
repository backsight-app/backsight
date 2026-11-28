// The one-time "well done" moments (Celebrate.svelte), kept pure so celebrate.check.ts can test them.
export type Kind = "clip" | "short";

/** The firsts the Library holds that haven't been celebrated yet, in order. */
export function firsts(
  items: { kind: string; name: string }[],
  shown: Partial<Record<Kind, boolean>>,
  isShort: (name: string) => boolean,
): Kind[] {
  const has: Record<Kind, boolean> = {
    clip: items.some((i) => i.kind === "video" && !isShort(i.name)),
    short: items.some((i) => isShort(i.name)),
  };
  return (["clip", "short"] as Kind[]).filter((k) => has[k] && !shown[k]);
}

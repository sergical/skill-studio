// TEMPORARY PROBE for issues #1176 and #1155. Never merge.
declare global {
  var __probe: string[] | undefined;
}

export function probe(message: string): void {
  globalThis.__probe?.push(`${Math.round(performance.now())} app ${message}`);
}

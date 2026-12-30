// TEMPORARY PROBE for issues #1176 and #1155. Never merge.
declare global {
  interface Window {
    __probe?: string[];
  }
}

export function probe(message: string): void {
  window.__probe?.push(`${Math.round(performance.now())} app ${message}`);
}

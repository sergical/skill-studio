/** True when an ellipsis hides part of the element's one line of text. */
export function isClipped(element: HTMLElement | null): boolean {
  return element !== null && element.scrollWidth > element.clientWidth;
}

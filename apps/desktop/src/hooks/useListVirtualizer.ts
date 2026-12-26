// ============================================================================
// useListVirtualizer - Draws only the rows in view of a long list: the skill
// list (`SkillListTable`) and the coverage grid (`SkillCoverageMatrix`).
// ============================================================================

import {
  observeElementRect as observeDefaultElementRect,
  useVirtualizer,
} from "@tanstack/react-virtual";

/** While the list is `hidden` behind an open skill's page, the scroll element measures 0x0 -
 * ignoring that keeps the virtualizer's last real range instead of collapsing it to nothing, so the
 * list doesn't blank for a frame when it's shown again. */
const observeShownRect: typeof observeDefaultElementRect = (instance, cb) =>
  observeDefaultElementRect(instance, (rect) => {
    if (rect.width === 0 && rect.height === 0) return;
    cb(rect);
  });

/** `useVirtualizer`'s instance holds mutable methods (`scrollToIndex`, `getVirtualItems`) that
 * can't be memoized - calling it directly makes React Compiler bail out of memoizing the whole
 * component. Isolating the call in its own hook, opted out of compilation, keeps that limitation
 * local instead. */
export function useListVirtualizer(
  options: Parameters<typeof useVirtualizer<HTMLElement, HTMLElement>>[0],
) {
  "use no memo";
  // oxlint-disable-next-line react/incompatible-library -- this hook is opted out of compilation above.
  const virtualizer = useVirtualizer({ observeElementRect: observeShownRect, ...options }); // react-doctor-disable-line react-hooks-js/incompatible-library
  // Read here, not in the caller: the instance keeps its identity, so a compiled caller would
  // cache the first (empty) range.
  return { virtualizer, virtualItems: virtualizer.getVirtualItems() };
}

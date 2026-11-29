import type { MouseEvent } from "react";

const CLOSING = "data-closing";

/**
 * Click handler for the <summary> of a `homeSectionStyles.disclosure`. It lets
 * an open <details> animate shut: Safari hides the content of a <details> the
 * moment `open` goes away, so the close could not be seen there. The handler
 * keeps `open`, marks the element as closing, which starts the CSS transitions,
 * and removes `open` when they end. A click while it closes opens it again.
 */
export function closeDisclosureWithMotion(event: MouseEvent<HTMLElement>) {
  const details = event.currentTarget.closest("details");
  if (!details?.open) return;
  event.preventDefault();
  if (details.hasAttribute(CLOSING)) {
    details.removeAttribute(CLOSING);
    return;
  }
  details.setAttribute(CLOSING, "");
  const transitions = (details.getAnimations?.({ subtree: true }) ?? []).filter(
    (animation) => animation instanceof CSSTransition,
  );
  void Promise.allSettled(transitions.map((transition) => transition.finished)).then(() => {
    if (!details.hasAttribute(CLOSING)) return;
    details.open = false;
    details.removeAttribute(CLOSING);
  });
}

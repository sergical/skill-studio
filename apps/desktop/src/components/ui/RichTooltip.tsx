// ============================================================================
// RichTooltip - a structured tooltip with icons, a grid of columns, or mono
// paths, built straight on the kit's Tooltip primitives. TooltipControl (plain
// text) is this with a text body, so the app has one tooltip shell.
// `RichTooltipScope` shares one Tooltip root across a whole list of rows:
// each tooltip inside it renders only a detached trigger, so a 378-row list
// mounts one tooltip instance instead of hundreds, and the scope says where
// that tooltip opens (`side`, `align`). `ClippedTooltip` shows the full text
// of an element only while that element cuts it off.
//
// The app has no browser tooltips: a `title` attribute on a DOM element fails
// lint (`react/forbid-dom-props` in .oxlintrc.json).
// ============================================================================

import { createContext, useContext, useState } from "react";
import type { ComponentProps, ReactElement, ReactNode } from "react";
import { createTooltipHandle, Tooltip, TooltipContent, TooltipTrigger } from "@skill-studio/ui";
import type { TooltipHandle } from "@skill-studio/ui";

interface RichTooltipProps extends Pick<
  ComponentProps<typeof TooltipTrigger>,
  "delay" | "closeOnClick"
> {
  content: ReactNode;
  children: ReactElement;
}

const CONTENT_CLASS =
  "max-w-none flex-col items-start gap-0.5 bg-bg-elevated text-small text-text-primary shadow-md ring-1 ring-border [&>[data-slot=tooltip-arrow]]:hidden";

/** The handle a `RichTooltipScope` shares with every `RichTooltip` inside it. `null` outside a
 * scope, so `RichTooltip` falls back to mounting its own root. */
const RichTooltipHandleContext = createContext<TooltipHandle<RichTooltipPayload> | null>(null);

/** A trigger's content, resolved when the tooltip opens - it returns `null` to show nothing, e.g.
 * a chip whose name only needs a tooltip once it has actually clipped. */
type RichTooltipPayload = () => ReactNode;

/** The active scope's handle, for a caller (e.g. `SkillLocationCell`'s clipped-only project chip)
 * that needs to build its own detached trigger instead of going through `RichTooltip` directly.
 * `null` outside a scope. */
export function useRichTooltipHandle(): TooltipHandle<RichTooltipPayload> | null {
  return useContext(RichTooltipHandleContext);
}

/** Marks a trigger whose tooltip opens only while the trigger's own text is cut off. */
const CLIPPED_ONLY = "data-clipped-only";

/** Refuses to open a `ClippedTooltip` whose text fits. Measured when the tooltip is about to
 * show, not at mount: most text never clips, so most rows never pay for a measurement. */
const openOnlyWhenClipped: NonNullable<ComponentProps<typeof Tooltip>["onOpenChange"]> = (
  open,
  details,
) => {
  const trigger = details.trigger;
  if (!open || !trigger?.hasAttribute(CLIPPED_ONLY)) return;
  if (trigger.scrollWidth <= trigger.clientWidth) details.cancel();
};

interface RichTooltipScopeProps {
  /** The side of the trigger the list's tooltip opens on. Above it when not set. */
  side?: ComponentProps<typeof TooltipContent>["side"];
  /** The edge of the trigger the tooltip lines up with. Centred on it when not set. */
  align?: ComponentProps<typeof TooltipContent>["align"];
  children: ReactNode;
}

/** Wraps a list of rows in one shared Tooltip root, keyed by a handle - the same provider delay
 * and instant switching between adjacent triggers, but one root instead of one per row. */
export function RichTooltipScope({ side, align, children }: RichTooltipScopeProps) {
  // Lazy state, not `useMemo`: one handle per mount. The setter is never called, since the handle
  // never changes; `hook-use-state` still requires the pair.
  const [handle, setHandle] = useState(() => createTooltipHandle<RichTooltipPayload>());
  void setHandle;
  return (
    <RichTooltipHandleContext.Provider value={handle}>
      {children}
      <Tooltip handle={handle} onOpenChange={openOnlyWhenClipped}>
        {({ payload }) => {
          const content = payload?.();
          if (content === null || content === undefined) return null;
          return (
            <TooltipContent sideOffset={6} side={side} align={align} className={CONTENT_CLASS}>
              {content}
            </TooltipContent>
          );
        }}
      </Tooltip>
    </RichTooltipHandleContext.Provider>
  );
}

export function RichTooltip({ content, children, ...trigger }: RichTooltipProps) {
  const handle = useContext(RichTooltipHandleContext);
  if (handle) {
    return (
      <TooltipTrigger handle={handle} payload={() => content} render={children} {...trigger} />
    );
  }
  return (
    <Tooltip>
      <TooltipTrigger render={children} {...trigger} />
      <TooltipContent sideOffset={6} className={CONTENT_CLASS}>
        {content}
      </TooltipContent>
    </Tooltip>
  );
}

interface ClippedTooltipProps {
  /** The full text. */
  content: string;
  /** A path or a command: monospace, on one line. */
  mono?: boolean;
  /** The element that cuts the text off (`truncate`), not a wrapper around it. */
  children: ReactElement;
}

/** Shows the full text of `children` in a tooltip, and only while `children` cuts it off. Text
 * that fits gets no tooltip: it would repeat what is on screen. */
export function ClippedTooltip({ content, mono = false, children }: ClippedTooltipProps) {
  const handle = useContext(RichTooltipHandleContext);
  const body = (
    <span
      className={
        mono
          ? "font-mono whitespace-nowrap select-text"
          : "max-w-65 text-pretty whitespace-pre-line"
      }
    >
      {content}
    </span>
  );
  const clippedOnly = { [CLIPPED_ONLY]: "" };
  if (handle) {
    return (
      <TooltipTrigger handle={handle} payload={() => body} render={children} {...clippedOnly} />
    );
  }
  return (
    <Tooltip onOpenChange={openOnlyWhenClipped}>
      <TooltipTrigger render={children} {...clippedOnly} />
      <TooltipContent sideOffset={6} className={CONTENT_CLASS}>
        {body}
      </TooltipContent>
    </Tooltip>
  );
}

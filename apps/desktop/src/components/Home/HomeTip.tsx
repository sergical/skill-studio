// ============================================================================
// HomeTip - The app's tooltip for a row or a mark on Home. A `HomeTipScope`
// shares one tooltip between its rows (a `RichTooltipScope`) and says where
// it opens: a row as wide as its list opens it under the row's start, next to
// the text it is about; centred above the row it would land far from that
// text and on top of what sits over the list. The first tooltip waits and the
// next ones in a sweep open at once (the app's one provider). A tooltip says
// only what its row does not: text the row clipped, or one more fact. With
// nothing to add, none opens.
// ============================================================================

import type { ReactElement, ReactNode } from "react";
import type { BriefLine } from "@skill-studio/lib";
import { cn, TooltipTrigger } from "@skill-studio/ui";
import { RichTooltipScope, useRichTooltipHandle } from "../ui/RichTooltip";

interface HomeTipScopeProps {
  /** `"row"` opens under the trigger's start; `"mark"` opens centred above it. */
  place: "row" | "mark";
  children: ReactNode;
}

export function HomeTipScope({ place, children }: HomeTipScopeProps) {
  return (
    <RichTooltipScope
      side={place === "row" ? "bottom" : "top"}
      align={place === "row" ? "start" : "center"}
    >
      {children}
    </RichTooltipScope>
  );
}

interface HomeTipProps {
  /** Read when the tooltip is about to open, so it can measure what the row clipped. */
  lines: () => BriefLine[];
  children: ReactElement;
}

export function HomeTip({ lines, children }: HomeTipProps) {
  const handle = useRichTooltipHandle();
  if (!handle) return children;
  return (
    <TooltipTrigger
      handle={handle}
      payload={() => {
        const shown = lines();
        if (shown.length === 0) return null;
        return shown.map((line) => (
          <span
            key={line.text}
            className={cn(
              "block",
              line.mono && "font-mono",
              line.mono || line.oneLine ? "whitespace-nowrap" : "max-w-65 text-pretty",
            )}
          >
            {line.text}
          </span>
        ));
      }}
      render={children}
    />
  );
}

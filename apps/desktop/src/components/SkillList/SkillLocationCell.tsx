// ============================================================================
// SkillLocationCell - the shared Location group: where on disk the skill
// sits, independent of which harnesses reach it. A project is named; Global is
// the usual place, so it is left to the screen reader. The project chip's
// tooltip is exception-only: it only appears once the truncated name has
// actually clipped, checked lazily on hover/focus rather than measured for
// every row up front.
// ============================================================================

import { useRef, useState } from "react";
import { TooltipTrigger } from "@skill-studio/ui";
import { RichTooltip, useRichTooltipHandle } from "../ui/RichTooltip";
import type { DiskLocation } from "./skill-row-state";

function ProjectChip({ location }: { location: DiskLocation }) {
  const nameRef = useRef<HTMLSpanElement>(null);
  const [truncated, setTruncated] = useState(false);
  const handle = useRichTooltipHandle();

  /** Measured when a tooltip is about to show, not at mount - most project names never clip, so
   * most rows never pay for a measurement at all. */
  function isClipped() {
    const el = nameRef.current;
    return el !== null && el.scrollWidth > el.clientWidth;
  }
  function checkTruncated() {
    setTruncated(isClipped());
  }

  const chip = (
    <span
      className="inline-flex min-w-0 items-center"
      // Outside a shared scope the chip only becomes a tooltip trigger once hovered and clipped.
      onPointerEnter={handle ? undefined : checkTruncated}
      onFocus={handle ? undefined : checkTruncated}
    >
      <span ref={nameRef} className="truncate text-small text-text-secondary">
        {location.name}
      </span>
    </span>
  );
  // A project chip only gets a tooltip once its name has actually clipped.
  const content = <span className="text-small">{location.name}</span>;
  // In a scope the chip is always a trigger - swapping elements on hover would miss the hover that
  // caused it - and the shared tooltip shows nothing when the name fits.
  if (handle) {
    return (
      <TooltipTrigger
        handle={handle}
        payload={() => (isClipped() ? content : null)}
        render={chip}
      />
    );
  }
  if (!truncated) return chip;
  return <RichTooltip content={content}>{chip}</RichTooltip>;
}

/** The "+N" chip's tooltip: one line per hidden project. */
function OverflowTooltip({ hidden }: { hidden: DiskLocation[] }) {
  return (
    <div className="flex flex-col gap-1 text-small">
      {hidden.map((location) => (
        <span key={location.path} className="flex items-center gap-1.5 text-text-tertiary">
          {location.name}
        </span>
      ))}
    </div>
  );
}

/** Where the skill sits on disk: its first project, then a "+N" for the others. */
export function SkillLocationCell({ locations }: { locations: DiskLocation[] }) {
  if (locations.length === 0) {
    return <span className="text-small text-text-tertiary">Nowhere</span>;
  }
  const projects = locations.filter((location) => location.kind === "project");
  const [shown, ...hidden] = projects;
  return (
    <span className="inline-flex min-w-0 items-center gap-2">
      {projects.length < locations.length && <span className="sr-only">Global</span>}
      {shown && <ProjectChip location={shown} />}
      {hidden.length > 0 && (
        <RichTooltip content={<OverflowTooltip hidden={hidden} />}>
          <span className="shrink-0 text-small text-text-tertiary">+{hidden.length}</span>
        </RichTooltip>
      )}
    </span>
  );
}

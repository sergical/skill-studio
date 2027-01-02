// ============================================================================
// SkillLocationCell - the shared Location group: where on disk the skill
// sits (global home folders, added project roots), independent of which
// harnesses reach it. The project chip's tooltip is exception-only: it only
// appears once the truncated name has actually clipped, checked lazily on
// hover/focus rather than measured for every row up front.
// ============================================================================

import { useRef, useState } from "react";
import { FolderGit2, Globe } from "lucide-react";
import { TooltipTrigger } from "@skill-studio/ui";
import { RichTooltip, useRichTooltipHandle } from "../ui/RichTooltip";
import type { DiskLocation } from "./skill-row-state";

function LocationItem({ location, isOnly }: { location: DiskLocation; isOnly: boolean }) {
  const nameRef = useRef<HTMLSpanElement>(null);
  const [truncated, setTruncated] = useState(false);
  const isProject = location.kind === "project";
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

  if (!isProject && isOnly) {
    return (
      <span className="inline-flex items-center gap-1 text-small text-text-tertiary">
        <Globe size={13} className="shrink-0" aria-hidden />
        {location.name}
      </span>
    );
  }
  // Beside a project, the globe alone leaves the room to the project's name.
  if (!isProject) {
    return (
      <RichTooltip content={<span className="text-small">{location.name}</span>}>
        <span
          role="img"
          aria-label={location.name}
          className="inline-flex shrink-0 items-center text-text-tertiary"
        >
          <Globe size={13} aria-hidden />
        </span>
      </RichTooltip>
    );
  }
  const chip = (
    <span
      className="inline-flex min-w-0 max-w-[120px] items-center gap-1"
      // Outside a shared scope the chip only becomes a tooltip trigger once hovered and clipped.
      onPointerEnter={handle ? undefined : checkTruncated}
      onFocus={handle ? undefined : checkTruncated}
    >
      <FolderGit2 size={13} className="shrink-0 text-text-tertiary" aria-hidden />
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

/** The "+N" chip's tooltip: one line per hidden location, its own kind icon and name. */
function OverflowTooltip({ hidden }: { hidden: DiskLocation[] }) {
  return (
    <div className="flex flex-col gap-1 text-small">
      {hidden.map((location) => (
        <span
          key={`${location.kind}-${location.path}`}
          className="flex items-center gap-1.5 text-text-tertiary"
        >
          {location.kind === "global" ? (
            <Globe size={13} aria-hidden />
          ) : (
            <FolderGit2 size={13} aria-hidden />
          )}
          {location.name}
        </span>
      ))}
    </div>
  );
}

/** Where the skill sits on disk: up to two locations, then a "+N" overflow. */
export function SkillLocationCell({ locations }: { locations: DiskLocation[] }) {
  if (locations.length === 0) {
    return <span className="text-small text-text-tertiary">Nowhere</span>;
  }
  const shown = locations.slice(0, 2);
  const hidden = locations.slice(2);
  return (
    <span className="inline-flex min-w-0 items-center gap-2">
      {shown.map((location) => (
        <LocationItem
          key={`${location.kind}-${location.path}`}
          location={location}
          isOnly={locations.length === 1}
        />
      ))}
      {hidden.length > 0 && (
        <RichTooltip content={<OverflowTooltip hidden={hidden} />}>
          <span className="shrink-0 text-small text-text-tertiary">+{hidden.length}</span>
        </RichTooltip>
      )}
    </span>
  );
}

// ============================================================================
// Skill Studio - Closing finale
// The download section and footer over the desktop app's welcome dither, which
// glows up from the bottom and fills a giant "Skill Studio" cut off by the page edge
// ============================================================================

import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";

import { siteLayout } from "../SiteChrome";
import { finaleCtaMarker } from "./ClosingFinale.stylex";
import { DITHER_COLORS } from "./dither-colors";
import { WarpDither } from "./WarpDither";
import { homeSpacing } from "./HomeSection.stylex";
import { siteTokens, type SiteTheme } from "../SiteTheme.stylex";

const WORDMARK_TEXT = "Skill Studio";
const WORDMARK_FONT =
  'system-ui, -apple-system, BlinkMacSystemFont, "SF Pro Display", "Segoe UI", sans-serif';
// The share of the letters' height that the page edge cuts off.
const WORDMARK_CROP = 0.28;

// The faint glow that rises behind the footer. The letters themselves show at full strength.
const GLOW_MASK =
  "radial-gradient(ellipse 120% var(--finale-glow-reach) at 50% 100%, rgb(0 0 0 / var(--finale-glow-alpha)), transparent)";

interface Wordmark {
  url: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

function drawWordmark(width: number) {
  const canvas = document.createElement("canvas");
  const ctx = canvas.getContext("2d");
  if (!ctx) return null;
  const font = (px: number) => `720 ${px}px ${WORDMARK_FONT}`;
  ctx.font = font(100);
  ctx.letterSpacing = "-4px";
  const probe = ctx.measureText(WORDMARK_TEXT);
  const size = (100 * width) / (probe.actualBoundingBoxLeft + probe.actualBoundingBoxRight);
  const tracking = `${-0.04 * size}px`;
  ctx.font = font(size);
  ctx.letterSpacing = tracking;
  const metrics = ctx.measureText(WORDMARK_TEXT);
  const ascent = metrics.actualBoundingBoxAscent;
  const pad = Math.round(size * 0.04);
  const height = Math.round(pad + ascent * (1 - WORDMARK_CROP));
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  canvas.width = Math.round(width * dpr);
  canvas.height = Math.round(height * dpr);
  ctx.scale(dpr, dpr);
  ctx.font = font(size);
  ctx.letterSpacing = tracking;
  ctx.fillText(WORDMARK_TEXT, metrics.actualBoundingBoxLeft, pad + ascent);
  return { url: canvas.toDataURL(), height };
}

/** Draws the wordmark to fit the slot's content box, positioned relative to the finale. */
function useWordmark(
  finaleRef: React.RefObject<HTMLElement | null>,
  slotRef: React.RefObject<HTMLElement | null>,
) {
  const [wordmark, setWordmark] = useState<Wordmark | null>(null);
  useLayoutEffect(() => {
    const finale = finaleRef.current;
    const slot = slotRef.current;
    if (!finale || !slot) return;
    let cancelled = false;
    let drawnWidth = 0;
    let drawn: { url: string; height: number } | null = null;
    const update = () => {
      const style = getComputedStyle(slot);
      const paddingLeft = Number.parseFloat(style.paddingLeft);
      const width = slot.clientWidth - paddingLeft - Number.parseFloat(style.paddingRight);
      if (width <= 0) return;
      if (width !== drawnWidth) {
        drawn = drawWordmark(width);
        drawnWidth = width;
      }
      if (!drawn || cancelled) return;
      const next = {
        url: drawn.url,
        height: drawn.height,
        width,
        x: slot.offsetLeft + paddingLeft,
        // The slot sits at the bottom, so its top is the finale's height minus its own.
        y: finale.clientHeight - drawn.height,
      };
      setWordmark((prev) =>
        prev && prev.url === next.url && prev.x === next.x && prev.y === next.y ? prev : next,
      );
    };
    void document.fonts.ready.then(() => !cancelled && update());
    const observer = new ResizeObserver(update);
    observer.observe(finale);
    return () => {
      cancelled = true;
      observer.disconnect();
    };
  }, [finaleRef, slotRef]);
  return wordmark;
}

interface ClosingFinaleProps {
  theme: SiteTheme;
  children: ReactNode;
}

export function ClosingFinale({ theme, children }: ClosingFinaleProps) {
  const finaleRef = useRef<HTMLDivElement>(null);
  const slotRef = useRef<HTMLDivElement>(null);
  const wordmark = useWordmark(finaleRef, slotRef);
  const colors = DITHER_COLORS[theme];

  return (
    <div ref={finaleRef} data-theme-bound {...stylex.props(styles.finale)}>
      {wordmark && (
        <div
          aria-hidden="true"
          {...stylex.props(styles.dither)}
          style={{
            // Shows under the canvas only when WebGL fails, so the wordmark stays readable.
            backgroundColor: colors.front,
            maskImage: `url(${wordmark.url}), ${GLOW_MASK}`,
            maskPosition: `${wordmark.x}px ${wordmark.y}px, 0 0`,
            maskRepeat: "no-repeat",
            maskSize: `${wordmark.width}px ${wordmark.height}px, 100% 100%`,
          }}
        >
          <WarpDither colorBack={colors.back} colorFront={colors.front} />
        </div>
      )}
      {children}
      <div
        ref={slotRef}
        aria-hidden="true"
        {...stylex.props(siteLayout.container)}
        style={{ height: wordmark?.height ?? 0 }}
      />
    </div>
  );
}

const styles = stylex.create({
  finale: {
    // A line above and the footer's line below frame the closing section.
    borderTopColor: siteTokens.border,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    isolation: "isolate",
    marginTop: homeSpacing.sectionGap,
    position: "relative",
    // The glow swells toward the download button while it is hovered.
    "--finale-glow-alpha": {
      default: 0.32,
      "@media (hover: hover) and (pointer: fine)": {
        [stylex.when.descendant(":hover", finaleCtaMarker)]: 0.6,
      },
    },
    "--finale-glow-reach": {
      default: "78%",
      "@media (hover: hover) and (pointer: fine)": {
        [stylex.when.descendant(":hover", finaleCtaMarker)]: "95%",
      },
    },
    transition: {
      default:
        "--finale-glow-alpha 500ms cubic-bezier(0.32, 0.72, 0, 1), --finale-glow-reach 500ms cubic-bezier(0.32, 0.72, 0, 1)",
      "@media (prefers-reduced-motion: reduce)": "none",
    },
  },
  dither: {
    inset: 0,
    pointerEvents: "none",
    position: "absolute",
    userSelect: "none",
    zIndex: -1,
  },
});

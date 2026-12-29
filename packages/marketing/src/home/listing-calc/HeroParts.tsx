// Hero and closing CTAs, their one-line notes, and the dither layer whose glow rises while the
// hero button is hovered.
import { useEffect, useRef, useState, type Ref } from "react";
import * as stylex from "@stylexjs/stylex";
import { Button } from "@skill-studio/ui";
import { Check, Copy, Download, Share } from "lucide-react";

import { Arrow } from "../../MarketingBrand";
import { finaleCtaMarker } from "../ClosingFinale.stylex";
import { DITHER_COLORS } from "../dither-colors";
import { MetaLink } from "../MetaLink";
import { TRIAL_PROMPT } from "../trial-prompt";
import { useCopyFlash } from "../useCopyFlash";
import { WarpDither } from "../WarpDither";
import {
  CLI_DOCS_URL,
  DOWNLOAD_INTEL_URL,
  DOWNLOAD_URL,
  MCP_DOCS_URL,
  SITE_URL,
} from "../../site-links";
import { homeSectionStyles } from "../HomeSection.stylex";
import { siteTokens, siteType, type SiteTheme } from "../../SiteTheme.stylex";
import { heroCtaMarker } from "./hero.stylex";
import "./agent-prompt.css";

import type { CopyCount } from "../../site-click-counts";

const TOUCH_DEVICE = "@media (hover: none) and (pointer: coarse)";
const COMPACT_HEADER = "@media (max-width: 400px), (hover: none) and (pointer: coarse)";
const HOVER = "@media (hover: hover) and (pointer: fine)";
const MOTION_HOVER =
  "@media (prefers-reduced-motion: no-preference) and (hover: hover) and (pointer: fine)";
const REDUCED = "@media (prefers-reduced-motion: reduce)";
const SETTLE = "cubic-bezier(0.32, 0.72, 0, 1)";
const checkPop = stylex.keyframes({
  from: { opacity: 0, transform: "scale(0.92) rotate(-6deg)" },
  "55%": { opacity: 1, transform: "scale(1.07) rotate(2deg)" },
  to: { opacity: 1, transform: "scale(1) rotate(0deg)" },
});
const labelIn = stylex.keyframes({
  from: { opacity: 0, transform: "translateY(4px)" },
  to: { opacity: 1, transform: "translateY(0)" },
});

/** A phone can share the Mac download instead of trying to open a disk image. */
function ShareDownload() {
  const { copied, copy } = useCopyFlash();
  const send = () => {
    if (!navigator.share) return copy(SITE_URL);
    void navigator.share({ title: "Skill Studio for Mac", url: SITE_URL }).catch(() => {});
  };
  return (
    <Button
      type="button"
      onClick={send}
      {...stylex.props(finaleCtaMarker, heroPartStyles.primaryButton, styles.touchOnly)}
    >
      <span aria-live="polite">{copied ? "Link copied" : "Send to my Mac"}</span>
      <span aria-hidden="true" {...stylex.props(heroPartStyles.primaryButtonArrow)}>
        {copied ? <Check size={18} /> : <Share size={18} />}
      </span>
    </Button>
  );
}

/** The closing section's download. */
export function DownloadButton() {
  return (
    <>
      <a
        href={DOWNLOAD_URL}
        {...stylex.props(finaleCtaMarker, heroPartStyles.primaryButton, styles.pointerOnly)}
      >
        <span>Download for macOS</span>
        <span aria-hidden="true" {...stylex.props(heroPartStyles.primaryButtonArrow)}>
          <span {...stylex.props(styles.arrowNudge)}>
            <Arrow />
          </span>
        </span>
      </a>
      <ShareDownload />
    </>
  );
}

export function CopyAgentPromptButton() {
  const { copied, copy } = useCopyFlash();
  const wrap = useRef<HTMLDivElement>(null);
  const [manual, setManual] = useState(false);
  const [dismissed, setDismissed] = useState(false);

  useEffect(() => {
    function dismiss(event: KeyboardEvent) {
      if (event.key !== "Escape") return;
      setDismissed(true);
      setManual(false);
    }
    function outside(event: PointerEvent) {
      if (wrap.current && !event.composedPath().includes(wrap.current)) setManual(false);
    }
    if (manual) document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", dismiss);
    return () => {
      document.removeEventListener("keydown", dismiss);
      document.removeEventListener("pointerdown", outside);
    };
  }, [manual]);

  return (
    <div
      ref={wrap}
      className="prompt-wrap"
      data-dismissed={dismissed}
      data-manual={manual}
      onPointerEnter={() => setDismissed(false)}
      onFocus={() => setDismissed(false)}
    >
      <Button
        type="button"
        aria-description="Checks your skills and asks before making changes."
        aria-details="agent-prompt"
        data-copy-count={"trial_prompt" satisfies CopyCount}
        onClick={() =>
          copy(TRIAL_PROMPT, (success) => {
            setDismissed(success);
            setManual(!success);
          })
        }
        aria-label={copied ? "Copied. Paste it into your agent" : "Copy agent prompt"}
        {...stylex.props(heroCtaMarker, heroPartStyles.primaryButton)}
      >
        <span aria-hidden="true" {...stylex.props(styles.copyLabelSlot)}>
          <span {...stylex.props(styles.copyLabelFace, !copied && styles.copyFaceOn)}>
            Copy agent prompt
          </span>
          {copied ? (
            <span key="copied" {...stylex.props(styles.copyLabelFace, styles.copyLabelPop)}>
              Paste it into an agent
            </span>
          ) : null}
        </span>
        <span
          data-prompt-icon
          aria-hidden="true"
          {...stylex.props(heroPartStyles.primaryButtonArrow)}
        >
          <span {...stylex.props(styles.copyIconSlot)}>
            <span {...stylex.props(styles.copyIconFace, !copied && styles.copyFaceOn)}>
              <Copy size={18} />
            </span>
            {copied ? (
              <span key="check" {...stylex.props(styles.copyIconFace, styles.copyCheckPop)}>
                <Check size={18} />
              </span>
            ) : null}
          </span>
        </span>
        <span aria-live="polite" {...stylex.props(homeSectionStyles.visuallyHidden)}>
          {manual
            ? "Copy manually from the prompt below."
            : copied
              ? "Copied. Paste it into your agent"
              : ""}
        </span>
      </Button>
      <div role="tooltip" id="agent-prompt" className="prompt-tip">
        {manual && <strong>Copy manually</strong>}
        <span>{TRIAL_PROMPT}</span>
      </div>
    </div>
  );
}

export function SetupLinks() {
  return (
    <nav aria-label="Other ways to get Skill Studio" {...stylex.props(styles.setupLinks)}>
      <span {...stylex.props(styles.pointerOnly)}>
        <MetaLink href={DOWNLOAD_INTEL_URL}>Intel build</MetaLink>
      </span>
      <MetaLink href={CLI_DOCS_URL}>CLI docs</MetaLink>
      <MetaLink href={MCP_DOCS_URL}>Set up MCP</MetaLink>
    </nav>
  );
}

// Let visitors try the product before adding a download to the sticky header.
export function HeaderDownload() {
  const [shown, setShown] = useState(false);
  useEffect(() => {
    // Observe the whole tour so a jump straight to How it works also crosses the boundary.
    const tour = document.getElementById("tour");
    const closing = document.getElementById("download");
    if (!tour || !closing || !("IntersectionObserver" in window)) {
      setShown(true);
      return;
    }
    let pastProduct = false;
    let reachedDownload = false;
    const observer = new IntersectionObserver((entries) => {
      for (const entry of entries) {
        if (entry.target === tour) pastProduct = entry.boundingClientRect.bottom <= 0;
        if (entry.target === closing)
          reachedDownload = entry.isIntersecting || entry.boundingClientRect.top < 0;
      }
      setShown(pastProduct && !reachedDownload);
    });
    observer.observe(tour);
    observer.observe(closing);
    return () => observer.disconnect();
  }, []);
  return (
    <div {...stylex.props(styles.headerCtaSlot, shown && styles.headerCtaSlotOn)}>
      <div {...stylex.props(styles.headerCtaClip, shown && styles.headerCtaClipOn)}>
        <a href={DOWNLOAD_URL} {...stylex.props(styles.headerCta, styles.directDownload)}>
          <Download aria-hidden="true" size={15} />
          Download
        </a>
        <a href="#download" {...stylex.props(styles.headerCta, styles.jumpToDownload)}>
          Get it
        </a>
      </div>
    </div>
  );
}

/**
 * The hero's warp dither. The outer layer reads the glow variables the hero sets while its
 * button is hovered; the inner layer is the one a pointer engine may move or brighten.
 */
export function HeroDither({
  theme,
  layerRef,
}: {
  theme: SiteTheme;
  layerRef?: Ref<HTMLDivElement>;
}) {
  return (
    <div aria-hidden="true" {...stylex.props(styles.dither)}>
      <div ref={layerRef} {...stylex.props(styles.ditherLayer)}>
        <WarpDither eager colorBack="#00000000" colorFront={DITHER_COLORS[theme].front} />
      </div>
    </div>
  );
}

// The glow rises slowly toward the button and retreats faster once the pointer leaves it.
const glowIn = `--hero-glow-alpha 500ms ${SETTLE}, --hero-glow-reach 600ms ${SETTLE}, --hero-glow-x 600ms ${SETTLE}`;
const glowOut = `--hero-glow-alpha 300ms ${SETTLE}, --hero-glow-reach 350ms ${SETTLE}, --hero-glow-x 350ms ${SETTLE}`;

/** How far the dither glows at rest and toward the hovered hero button. */
export const heroGlow = stylex.create({
  baseline: {
    "--hero-glow-alpha": {
      default: 0.45,
      [MOTION_HOVER]: { default: 0.45, [stylex.when.descendant(":hover", heroCtaMarker)]: 0.85 },
    },
    "--hero-glow-reach": {
      default: "70%",
      [MOTION_HOVER]: { default: "70%", [stylex.when.descendant(":hover", heroCtaMarker)]: "130%" },
    },
    "--hero-glow-x": {
      default: "70%",
      [MOTION_HOVER]: { default: "70%", [stylex.when.descendant(":hover", heroCtaMarker)]: "30%" },
    },
    transition: {
      default: glowOut,
      [MOTION_HOVER]: {
        default: glowOut,
        [stylex.when.descendant(":hover", heroCtaMarker)]: glowIn,
      },
    },
  },
});

export const heroPartStyles = stylex.create({
  primaryButton: {
    textDecoration: "none",
    alignItems: "center",
    backgroundColor: siteTokens.accent,
    borderColor: "oklch(1 0 0 / .28)",
    borderRadius: 12,
    borderStyle: "solid",
    borderWidth: 1,
    boxShadow: "0 1px 0 oklch(1 0 0 / .3) inset, 0 10px 30px oklch(0 0 0 / .3)",
    color: siteTokens.accentText,
    display: "inline-flex",
    fontFamily: "inherit",
    fontSize: siteType.body,
    fontWeight: 680,
    gap: 18,
    justifyContent: "space-between",
    minHeight: 54,
    cursor: "pointer",
    minWidth: 264,
    padding: "6px 6px 6px 18px",
    position: "relative",
    touchAction: "manipulation",
    ":focus-visible": { outline: `2px solid ${siteTokens.text}`, outlineOffset: 4 },
    transition:
      "background-color 150ms ease, box-shadow 150ms ease, transform 150ms cubic-bezier(0.25, 0.46, 0.45, 0.94)",
    [HOVER]: {
      ":hover": {
        backgroundColor: siteTokens.accentHover,
        boxShadow: "0 1px 0 oklch(1 0 0 / .35) inset, 0 14px 38px oklch(0 0 0 / .38)",
        transform: { default: "translateY(-1px)", [REDUCED]: "none" },
      },
      ":hover:active": {
        boxShadow: "0 1px 0 oklch(1 0 0 / .18) inset, 0 4px 12px oklch(0 0 0 / .24)",
        transform: { default: "translateY(1px) scale(.97)", [REDUCED]: "none" },
      },
    },
    ":active": {
      boxShadow: "0 1px 0 oklch(1 0 0 / .18) inset, 0 4px 12px oklch(0 0 0 / .24)",
      transform: { default: "translateY(1px) scale(.97)", [REDUCED]: "none" },
    },
    "@media (max-width: 600px)": { minHeight: 56, width: "100%" },
  },
  primaryButtonArrow: {
    alignItems: "center",
    backgroundColor: siteTokens.accentText,
    borderRadius: 6,
    color: siteTokens.text,
    display: "flex",
    height: 40,
    justifyContent: "center",
    overflow: "hidden",
    position: "relative",
    width: 40,
  },
  actions: {
    alignItems: "center",
    display: "flex",
    flexWrap: "wrap",
    gap: 14,
    "@media (max-width: 1080px)": { justifyContent: "center", width: "100%" },
  },
});

const styles = stylex.create({
  dither: {
    height: 680,
    insetInline: 0,
    maskImage:
      "radial-gradient(ellipse var(--hero-glow-reach) calc(var(--hero-glow-reach) + 10%) at var(--hero-glow-x) 0%, black 10%, transparent 72%)",
    opacity: "var(--hero-glow-alpha)",
    overflow: "hidden",
    pointerEvents: "none",
    position: "absolute",
    top: -64,
    zIndex: -1,
  },
  // Bigger than its mask, so a pointer engine can shift it without showing an edge.
  ditherLayer: {
    inset: -24,
    position: "absolute",
    translate: "calc(var(--hero-px, 0) * 18px) calc(var(--hero-py, 0) * 12px)",
  },
  // The slot grows from nothing, so the links beside it slide over instead of jumping.
  headerCtaSlot: {
    display: "grid",
    gridTemplateColumns: "0fr",
    marginLeft: "calc(-1 * var(--nav-gap))",
    opacity: 0,
    transition: {
      default: `grid-template-columns 260ms ${SETTLE}, margin-left 260ms ${SETTLE}, opacity 180ms ease-out, visibility 260ms`,
      [REDUCED]: "opacity 150ms ease-out",
    },
    visibility: "hidden",
  },
  headerCtaSlotOn: { gridTemplateColumns: "1fr", marginLeft: 0, opacity: 1, visibility: "visible" },
  headerCtaClip: { display: "flex", minWidth: 0, overflow: "hidden" },
  headerCtaClipOn: { overflow: "visible" },
  directDownload: { display: { default: "inline-flex", [COMPACT_HEADER]: "none" } },
  jumpToDownload: { display: { default: "none", [COMPACT_HEADER]: "inline-flex" } },
  headerCta: {
    alignItems: "center",
    backgroundColor: { default: siteTokens.accent, [HOVER]: { ":hover": siteTokens.accentHover } },
    borderRadius: 8,
    color: siteTokens.accentText,
    fontSize: siteType.label,
    fontWeight: 640,
    gap: 7,
    height: 36,
    paddingInline: "12px 14px",
    position: "relative",
    textDecoration: "none",
    whiteSpace: "nowrap",
    transition: "background-color 150ms ease, transform 150ms cubic-bezier(0.25, 0.46, 0.45, 0.94)",
    ":active": { transform: { default: "scale(.97)", [REDUCED]: "none" } },
    "::before": { content: '""', inset: "-4px 0", position: "absolute" },
  },
  setupLinks: {
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    flexWrap: "wrap",
    gap: "0 22px",
    marginTop: 10,
  },
  pointerOnly: { display: { default: "inline-flex", [TOUCH_DEVICE]: "none" } },
  touchOnly: { display: { default: "none", [TOUCH_DEVICE]: "inline-flex" } },
  // The arrow leans toward where the button goes while it is hovered.
  arrowNudge: {
    display: "flex",
    transform: {
      default: "none",
      [MOTION_HOVER]: {
        [stylex.when.ancestor(":hover", finaleCtaMarker)]: "translateX(3px)",
      },
    },
    transition: `transform 200ms ${SETTLE}`,
  },
  copyIconSlot: {
    display: "inline-grid",
    height: 18,
    placeItems: "center",
    width: 18,
  },
  copyLabelSlot: {
    display: "inline-grid",
    placeItems: "center start",
  },
  copyIconFace: {
    gridArea: "1 / 1",
    display: "flex",
    opacity: 0,
    transform: "scale(.92)",
    transition: `opacity 160ms ${SETTLE}, transform 160ms ${SETTLE}`,
    [REDUCED]: {
      transition: "opacity 120ms ease-out",
      transform: "none",
    },
  },
  copyLabelFace: {
    gridArea: "1 / 1",
    opacity: 0,
    transition: `opacity 160ms ${SETTLE}, transform 200ms ${SETTLE}`,
    whiteSpace: "nowrap",
    [REDUCED]: { transition: "opacity 120ms ease-out" },
  },
  copyFaceOn: { opacity: 1, transform: "none" },
  copyCheckPop: {
    opacity: 1,
    transform: "none",
    animationName: checkPop,
    animationDuration: "260ms",
    animationTimingFunction: "ease-out",
    animationFillMode: "both",
    [REDUCED]: { animationName: "none", opacity: 1 },
  },
  copyLabelPop: {
    opacity: 1,
    transform: "none",
    animationName: labelIn,
    animationDuration: "280ms",
    animationTimingFunction: SETTLE,
    animationFillMode: "both",
    [REDUCED]: { animationName: "none", opacity: 1 },
  },
});

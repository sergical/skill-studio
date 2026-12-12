// Hero and closing CTAs, their one-line notes, and the dither layer whose glow rises while the
// hero button is hovered.
import { useEffect, useState, type ReactNode, type Ref } from "react";
import * as stylex from "@stylexjs/stylex";
import { Check, Copy, Download } from "lucide-react";
import { AGENT_SETUP_PROMPT } from "@skill-studio/lib/agent-setup";

import { Arrow } from "../../MarketingBrand";
import { finaleCtaMarker } from "../ClosingFinale.stylex";
import { DITHER_COLORS } from "../dither-colors";
import { homeSectionStyles } from "../HomeSection.stylex";
import { useCopyFlash } from "../useCopyFlash";
import { WarpDither } from "../WarpDither";
import {
  CLI_DOCS_URL,
  DOWNLOAD_INTEL_URL,
  DOWNLOAD_URL,
  MCP_DOCS_URL,
  TRUST_LINE,
} from "../../site-links";
import { siteTokens, siteType, type SiteTheme } from "../../SiteTheme.stylex";
import { heroCtaMarker } from "./hero.stylex";

const TOUCH_DEVICE = "@media (hover: none) and (pointer: coarse)";
const HOVER = "@media (hover: hover) and (pointer: fine)";
const SETTLE = "cubic-bezier(0.32, 0.72, 0, 1)";
const SPRINGY = "cubic-bezier(0.34, 1.4, 0.64, 1)";
const checkPop = stylex.keyframes({
  from: { opacity: 0, transform: "scale(0.55) rotate(-12deg)" },
  "55%": { opacity: 1, transform: "scale(1.18) rotate(4deg)" },
  to: { opacity: 1, transform: "scale(1) rotate(0deg)" },
});
const labelIn = stylex.keyframes({
  from: { opacity: 0, transform: "translateY(4px)" },
  to: { opacity: 1, transform: "translateY(0)" },
});

/** Where a touch screen goes instead of a download: the product tour, which can send a link. */
function TourLink({ place }: { place: "hero" | "finale" }) {
  return (
    <a
      href="#product"
      data-theme-bound
      {...stylex.props(
        place === "hero" ? heroCtaMarker : finaleCtaMarker,
        styles.primaryButton,
        styles.touchOnly,
      )}
    >
      <span>Get Skill Studio</span>
      <span
        aria-hidden="true"
        {...stylex.props(
          styles.primaryButtonArrow,
          place === "finale" ? styles.arrowUp : styles.arrowDown,
        )}
      >
        <Arrow />
      </span>
    </a>
  );
}

/** The closing section's download. */
export function DownloadButton() {
  return (
    <>
      <a
        href={DOWNLOAD_URL}
        {...stylex.props(finaleCtaMarker, styles.primaryButton, styles.pointerOnly)}
      >
        <span>Download for macOS</span>
        <span aria-hidden="true" {...stylex.props(styles.primaryButtonArrow)}>
          <span {...stylex.props(styles.arrowNudge)}>
            <Arrow />
          </span>
        </span>
      </a>
      <TourLink place="finale" />
    </>
  );
}

/**
 * The hero's one button. A phone cannot run the prompt, so a touch screen gets the link to the
 * product tour instead.
 */
export function CopyAgentPromptButton() {
  const { copied, copy } = useCopyFlash();
  return (
    <>
      <button
        type="button"
        onClick={() => copy(AGENT_SETUP_PROMPT)}
        aria-label={copied ? "Copied. Paste it into your agent" : "Copy agent prompt"}
        {...stylex.props(heroCtaMarker, styles.primaryButton, styles.pointerOnly)}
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
        <span aria-hidden="true" {...stylex.props(styles.primaryButtonArrow)}>
          <span {...stylex.props(styles.copyIconSlot)}>
            <span {...stylex.props(styles.copyIconFace, !copied && styles.copyFaceOn)}>
              <Copy size={18} />
            </span>
            {/* Remount on each copy so the pop keyframe always plays (emil-css-animations). */}
            {copied ? (
              <span key="check" {...stylex.props(styles.copyIconFace, styles.copyCheckPop)}>
                <Check size={18} />
              </span>
            ) : null}
          </span>
        </span>
        <span aria-live="polite" {...stylex.props(styles.visuallyHidden)}>
          {copied ? "Copied. Paste it into your agent" : ""}
        </span>
      </button>
      <TourLink place="hero" />
    </>
  );
}

function TextLink({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a href={href} {...stylex.props(homeSectionStyles.textLink, styles.inlineLink)}>
      {children}
    </a>
  );
}

/** One line under the hero button. It is the hero's only way to the download. */
export function HeroMeta() {
  return (
    <p {...stylex.props(styles.fineprint)}>
      Free and open source · <TextLink href={DOWNLOAD_URL}>Mac app</TextLink> ·{" "}
      <TextLink href={CLI_DOCS_URL}>CLI</TextLink> ·{" "}
      <TextLink href={MCP_DOCS_URL}>MCP server</TextLink>
    </p>
  );
}

/** One line under the closing download button. */
export function TrustLine() {
  return (
    <>
      <p {...stylex.props(styles.fineprint, styles.pointerOnlyBlock)}>
        {TRUST_LINE} · <TextLink href={DOWNLOAD_INTEL_URL}>Intel build</TextLink> ·{" "}
        <TextLink href={CLI_DOCS_URL}>CLI</TextLink> ·{" "}
        <TextLink href={MCP_DOCS_URL}>MCP server</TextLink>
      </p>
      <p {...stylex.props(styles.fineprint, styles.touchOnlyBlock)}>
        {TRUST_LINE} · Download it on your Mac
      </p>
    </>
  );
}

export const HERO_ACTIONS_ID = "hero-actions";

/**
 * The header's download appears when the hero's button scrolls away, so the first screen asks
 * for one thing.
 */
export function HeaderDownload() {
  const [shown, setShown] = useState(false);
  useEffect(() => {
    const actions = document.getElementById(HERO_ACTIONS_ID);
    if (!actions || !("IntersectionObserver" in window)) {
      setShown(true);
      return;
    }
    const observer = new IntersectionObserver((entries) => {
      const last = entries[entries.length - 1];
      setShown(!last.isIntersecting && last.boundingClientRect.top < 0);
    });
    observer.observe(actions);
    return () => observer.disconnect();
  }, []);
  return (
    <div {...stylex.props(styles.headerCtaSlot, shown && styles.headerCtaSlotOn)}>
      <div {...stylex.props(styles.headerCtaClip, shown && styles.headerCtaClipOn)}>
        <a href={DOWNLOAD_URL} {...stylex.props(styles.headerCta, styles.pointerOnly)}>
          <Download aria-hidden="true" size={15} />
          Download
        </a>
        <a href="#product" data-theme-bound {...stylex.props(styles.headerCta, styles.touchOnly)}>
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
        <WarpDither colorBack="#00000000" colorFront={DITHER_COLORS[theme].front} />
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
      [stylex.when.descendant(":focus-visible", heroCtaMarker)]: 0.85,
      [HOVER]: { default: 0.45, [stylex.when.descendant(":hover", heroCtaMarker)]: 0.85 },
    },
    "--hero-glow-reach": {
      default: "70%",
      [stylex.when.descendant(":focus-visible", heroCtaMarker)]: "130%",
      [HOVER]: { default: "70%", [stylex.when.descendant(":hover", heroCtaMarker)]: "130%" },
    },
    "--hero-glow-x": {
      default: "70%",
      [stylex.when.descendant(":focus-visible", heroCtaMarker)]: "30%",
      [HOVER]: { default: "70%", [stylex.when.descendant(":hover", heroCtaMarker)]: "30%" },
    },
    transition: {
      default: glowOut,
      [stylex.when.descendant(":focus-visible", heroCtaMarker)]: glowIn,
      [HOVER]: { default: glowOut, [stylex.when.descendant(":hover", heroCtaMarker)]: glowIn },
    },
  },
});

export const heroPartStyles = stylex.create({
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
    marginLeft: -26,
    opacity: 0,
    transition: {
      default: `grid-template-columns 260ms ${SETTLE}, margin-left 260ms ${SETTLE}, opacity 180ms ease-out, visibility 260ms`,
      "@media (prefers-reduced-motion: reduce)": "opacity 150ms ease-out",
    },
    visibility: "hidden",
  },
  headerCtaSlotOn: { gridTemplateColumns: "1fr", marginLeft: 0, opacity: 1, visibility: "visible" },
  headerCtaClip: { display: "flex", minWidth: 0, overflow: "hidden" },
  headerCtaClipOn: { overflow: "visible" },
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
    ":active": { transform: "scale(.97)" },
    "::before": { content: '""', inset: "-4px 0", position: "absolute" },
  },
  fineprint: {
    color: siteTokens.muted,
    fontSize: siteType.note,
    lineHeight: 1.5,
    margin: "18px 0 0",
    textWrap: "balance",
  },
  inlineLink: {
    fontSize: "inherit",
    minHeight: "auto",
    textDecorationColor: siteTokens.border,
    textDecorationLine: "underline",
    textDecorationThickness: 1,
    textUnderlineOffset: 3,
    transition: "color 150ms ease-out, text-decoration-color 150ms ease-out",
    [HOVER]: { ":hover": { color: siteTokens.accent, textDecorationColor: "currentColor" } },
  },
  pointerOnly: { display: { default: "inline-flex", [TOUCH_DEVICE]: "none" } },
  touchOnly: { display: { default: "none", [TOUCH_DEVICE]: "inline-flex" } },
  pointerOnlyBlock: { display: { default: "block", [TOUCH_DEVICE]: "none" } },
  touchOnlyBlock: { display: { default: "none", [TOUCH_DEVICE]: "block" } },
  arrowDown: { transform: "rotate(90deg)" },
  arrowUp: { transform: "rotate(-90deg)" },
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
    transition:
      "background-color 150ms ease-out, box-shadow 150ms ease-out, transform 150ms ease-out",
    [HOVER]: {
      ":hover": {
        backgroundColor: siteTokens.accentHover,
        boxShadow: "0 1px 0 oklch(1 0 0 / .35) inset, 0 14px 38px oklch(0 0 0 / .38)",
        transform: "translateY(-1px)",
      },
      ":hover:active": {
        boxShadow: "0 1px 0 oklch(1 0 0 / .18) inset, 0 4px 12px oklch(0 0 0 / .24)",
        transform: "translateY(1px) scale(.97)",
      },
    },
    ":active": {
      boxShadow: "0 1px 0 oklch(1 0 0 / .18) inset, 0 4px 12px oklch(0 0 0 / .24)",
      transform: "translateY(1px) scale(.97)",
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
  // The arrow leans toward where the button goes while it is hovered.
  arrowNudge: {
    display: "flex",
    transform: {
      default: "none",
      [HOVER]: {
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
  visuallyHidden: {
    border: 0,
    clipPath: "inset(50%)",
    height: 1,
    margin: -1,
    overflow: "hidden",
    padding: 0,
    position: "absolute",
    whiteSpace: "nowrap",
    width: 1,
  },
  copyIconFace: {
    gridArea: "1 / 1",
    display: "flex",
    opacity: 0,
    transform: "scale(.92)",
    transition: `opacity 160ms ${SETTLE}, transform 160ms ${SETTLE}`,
    "@media (prefers-reduced-motion: reduce)": {
      transition: "opacity 120ms ease-out",
      transform: "none",
    },
  },
  copyLabelFace: {
    gridArea: "1 / 1",
    opacity: 0,
    transition: `opacity 160ms ${SETTLE}, transform 200ms ${SETTLE}`,
    whiteSpace: "nowrap",
    "@media (prefers-reduced-motion: reduce)": { transition: "opacity 120ms ease-out" },
  },
  copyFaceOn: { opacity: 1, transform: "none" },
  copyCheckPop: {
    opacity: 1,
    transform: "none",
    animationName: checkPop,
    animationDuration: "420ms",
    animationTimingFunction: SPRINGY,
    animationFillMode: "both",
    "@media (prefers-reduced-motion: reduce)": { animationName: "none", opacity: 1 },
  },
  copyLabelPop: {
    opacity: 1,
    transform: "none",
    animationName: labelIn,
    animationDuration: "280ms",
    animationTimingFunction: SETTLE,
    animationFillMode: "both",
    "@media (prefers-reduced-motion: reduce)": { animationName: "none", opacity: 1 },
  },
});

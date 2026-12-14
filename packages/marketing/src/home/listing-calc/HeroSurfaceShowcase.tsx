import { useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";
import { Button } from "@skill-studio/ui";
import { AppWindow, Plug, Terminal } from "lucide-react";

import { siteLayout } from "../../SiteChrome";
import { siteTokens, siteType, type SiteTheme } from "../../SiteTheme.stylex";
import { DITHER_COLORS } from "../dither-colors";
import { WarpDither } from "../WarpDither";
import { previewStyles } from "./hero.stylex";
import { HeroCliWindow, HeroMcpWindow } from "./HeroSurfacePanels";

const SURFACES = [
  { id: "app", label: "Desktop App", mobileLabel: "App", icon: AppWindow },
  { id: "cli", label: "CLI", mobileLabel: "CLI", icon: Terminal },
  { id: "mcp", label: "MCP Server", mobileLabel: "MCP", icon: Plug },
] as const;
type HeroSurfaceId = (typeof SURFACES)[number]["id"];

const ARROW_STEPS = new Map([
  ["ArrowRight", 1],
  ["ArrowDown", 1],
  ["ArrowLeft", -1],
  ["ArrowUp", -1],
]);

interface HeroSurfaceTabsProps {
  theme: SiteTheme;
  surface: HeroSurfaceId;
  onSelect: (surface: HeroSurfaceId) => void;
}

function HeroSurfaceTabs({ theme, surface, onSelect }: HeroSurfaceTabsProps) {
  const light = theme === "light";
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const pillRef = useRef<HTMLSpanElement>(null);
  const hasPositioned = useRef(false);
  const viaKeyboardRef = useRef(false);
  const activeIndex = SURFACES.findIndex((item) => item.id === surface);

  useLayoutEffect(() => {
    const syncPill = (animate: boolean) => {
      const btn = tabRefs.current[activeIndex];
      const pill = pillRef.current;
      if (!btn || !pill) return;
      pill.style.transition = animate ? "" : "none";
      pill.style.width = `${btn.offsetWidth}px`;
      pill.style.height = `${btn.offsetHeight}px`;
      pill.style.transform = `translate(${btn.offsetLeft}px, ${btn.offsetTop}px)`;
      pill.style.opacity = "1";
    };
    const animate = hasPositioned.current && !viaKeyboardRef.current;
    viaKeyboardRef.current = false;
    syncPill(animate);
    hasPositioned.current = true;
    const onResize = () => syncPill(false);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [activeIndex]);

  const onTabKeyDown = (event: KeyboardEvent) => {
    const step = ARROW_STEPS.get(event.key);
    if (!step) return;
    event.preventDefault();
    viaKeyboardRef.current = true;
    const nextIdx = (activeIndex + step + SURFACES.length) % SURFACES.length;
    onSelect(SURFACES[nextIdx].id);
    tabRefs.current[nextIdx]?.focus();
  };

  return (
    <div
      role="tablist"
      aria-label="Skill Studio surfaces"
      onKeyDown={onTabKeyDown}
      {...stylex.props(styles.tabTrack, light && styles.tabTrackLight)}
    >
      <span
        ref={pillRef}
        aria-hidden="true"
        {...stylex.props(styles.tabPill, light && styles.tabPillLight)}
      />
      {SURFACES.map((item, idx) => {
        const Icon = item.icon;
        const selected = item.id === surface;
        return (
          <Button
            key={item.id}
            ref={(el) => {
              tabRefs.current[idx] = el;
            }}
            type="button"
            role="tab"
            id={`surface-tab-${item.id}`}
            aria-selected={selected}
            aria-controls="surface-panel"
            tabIndex={selected ? 0 : -1}
            onClick={() => onSelect(item.id)}
            {...stylex.props(
              styles.tabBtn,
              light && styles.tabBtnLight,
              selected && (light ? styles.tabBtnOnLight : styles.tabBtnOn),
            )}
          >
            <Icon size={16} aria-hidden="true" />
            <span {...stylex.props(styles.desktopLabel)}>{item.label}</span>
            <span {...stylex.props(styles.mobileLabel)}>{item.mobileLabel}</span>
          </Button>
        );
      })}
    </div>
  );
}

interface HeroSurfaceShowcaseProps {
  theme: SiteTheme;
  desktop: ReactNode;
}

export function HeroSurfaceShowcase({ theme, desktop }: HeroSurfaceShowcaseProps) {
  const [surface, setSurface] = useState<HeroSurfaceId>("app");
  return (
    <section id="product" data-theme-bound {...stylex.props(siteLayout.container, styles.section)}>
      <div {...stylex.props(styles.frame, styles.frameBack(DITHER_COLORS[theme].back))}>
        <div aria-hidden="true" {...stylex.props(styles.dither)}>
          <WarpDither colorBack="#00000000" colorFront={DITHER_COLORS[theme].front} />
        </div>
        <div {...stylex.props(styles.topBar)}>
          <HeroSurfaceTabs theme={theme} surface={surface} onSelect={setSurface} />
        </div>
        {/* Keep each panel mounted so the desktop selection and expanded tool calls survive tab changes. */}
        <div
          id="surface-panel"
          role="tabpanel"
          aria-labelledby={`surface-tab-${surface}`}
          {...stylex.props(styles.panel)}
        >
          <div hidden={surface !== "app"} {...stylex.props(previewStyles.app)}>
            {desktop}
          </div>
          <div hidden={surface !== "cli"} {...stylex.props(previewStyles.recording)}>
            <HeroCliWindow />
          </div>
          <div hidden={surface !== "mcp"} {...stylex.props(previewStyles.recording)}>
            <HeroMcpWindow />
          </div>
        </div>
      </div>
    </section>
  );
}

const MOBILE = "@media (max-width: 680px)";
const HOVER = "@media (hover: hover) and (pointer: fine)";
const TOUCH_DEVICE = "@media (hover: none) and (pointer: coarse)";
const REDUCED = "@media (prefers-reduced-motion: reduce)";
const PRESS_EASE = "cubic-bezier(0.25, 0.46, 0.45, 0.94)";

const styles = stylex.create({
  section: { position: "relative", scrollMarginTop: 76 },
  frame: {
    position: "relative",
    isolation: "isolate",
    borderRadius: { default: 26, [MOBILE]: 20 },
    boxShadow: `inset 0 0 0 1px ${siteTokens.border}`,
    padding: {
      default: "clamp(20px, 2.2vw, 32px) clamp(20px, 2.8vw, 42px) clamp(20px, 2.8vw, 42px)",
      [MOBILE]: 12,
    },
  },
  frameBack: (color: string) => ({ backgroundColor: color }),
  dither: {
    position: "absolute",
    inset: "0 0 auto",
    height: 230,
    overflow: "hidden",
    borderRadius: "inherit",
    maskImage: "linear-gradient(black, transparent)",
    opacity: 0.48,
    pointerEvents: "none",
    zIndex: -1,
  },
  topBar: { display: "flex", marginBottom: { default: 20, [MOBILE]: 14 } },
  panel: {
    backgroundColor: siteTokens.surface,
    borderRadius: 14,
    overflow: "hidden",
    boxShadow: `0 0 0 1px ${siteTokens.border}, 0 12px 34px -8px #1a065f29`,
  },
  tabTrack: {
    alignItems: "center",
    backdropFilter: "blur(16px) saturate(1.4)",
    backgroundColor: "oklch(0.11 0.02 288 / .84)",
    borderRadius: 14,
    boxShadow: "inset 0 0 0 1px oklch(1 0 0 / .18), 0 12px 32px oklch(0 0 0 / .36)",
    display: { default: "inline-flex", "@media (max-width: 520px)": "grid" },
    gap: 3,
    gridTemplateColumns: {
      default: "none",
      "@media (max-width: 520px)": "repeat(3, minmax(0, 1fr))",
    },
    padding: 5,
    position: "relative",
    width: { default: "auto", "@media (max-width: 520px)": "100%" },
  },
  desktopLabel: {
    "@media (max-width: 520px)": { display: "none" },
  },
  mobileLabel: {
    display: { default: "none", "@media (max-width: 520px)": "inline" },
  },
  tabPill: {
    backgroundColor: "oklch(1 0 0 / .15)",
    borderRadius: 9,
    boxShadow: "inset 0 0 0 1px oklch(1 0 0 / .1)",
    left: 0,
    opacity: 0,
    pointerEvents: "none",
    position: "absolute",
    top: 0,
    transition: {
      default:
        "transform 240ms cubic-bezier(0.25, 1, 0.5, 1), width 240ms cubic-bezier(0.25, 1, 0.5, 1), height 240ms cubic-bezier(0.25, 1, 0.5, 1)",
      [REDUCED]: "none",
    },
  },
  tabBtn: {
    alignItems: "center",
    backgroundColor: "transparent",
    borderRadius: 9,
    borderWidth: 0,
    color: "oklch(0.84 0.015 290)",
    cursor: "pointer",
    display: "inline-flex",
    fontFamily: "inherit",
    fontSize: siteType.label,
    fontWeight: 600,
    gap: 8,
    justifyContent: "center",
    minHeight: { default: 42, [MOBILE]: 40, [TOUCH_DEVICE]: 44 },
    paddingInline: 16,
    position: "relative",
    touchAction: "manipulation",
    transition: `color 150ms ease, transform 150ms ${PRESS_EASE}`,
    whiteSpace: "nowrap",
    [HOVER]: { ":hover": { color: "#fff" } },
    ":active": { transform: "scale(.97)" },
    ":focus-visible": { outline: "2px solid oklch(0.97 0 0)", outlineOffset: 2 },
    [MOBILE]: { gap: 6, paddingInline: 10 },
  },
  tabBtnOn: {
    color: "#fff",
  },
  tabTrackLight: {
    backgroundColor: "oklch(1 0 0 / .78)",
    boxShadow:
      "inset 0 0 0 1px oklch(0.36 0.08 293 / .16), 0 8px 24px -8px oklch(0.3 0.08 293 / .24)",
  },
  tabPillLight: {
    backgroundColor: "oklch(0.36 0.08 293 / .12)",
    boxShadow: "inset 0 0 0 1px oklch(0.36 0.08 293 / .12)",
  },
  tabBtnLight: {
    color: siteTokens.muted,
    [HOVER]: { ":hover": { color: siteTokens.text } },
    ":focus-visible": { outline: `2px solid ${siteTokens.text}`, outlineOffset: 2 },
  },
  tabBtnOnLight: {
    color: siteTokens.text,
  },
});

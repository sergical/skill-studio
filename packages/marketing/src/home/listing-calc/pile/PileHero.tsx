import { useEffect, useLayoutEffect, useRef, useState } from "react";
import * as stylex from "@stylexjs/stylex";
import { RotateCcw } from "lucide-react";
import { Button } from "@skill-studio/ui";

import { siteLayout } from "../../../SiteChrome";
import { siteTokens, siteType, type SiteTheme } from "../../../SiteTheme.stylex";
import { useReducedMotion } from "../../../use-reduced-motion";
import { homeSectionStyles } from "../../HomeSection.stylex";
import { HERO_TITLE, HERO_SUBLINE } from "../hero-copy";
import { CopyAgentPromptButton, HeroDither, heroGlow, heroPartStyles } from "../HeroParts";
import { useHeroPointer } from "../useHeroPointer";
import type { Animation, Phase } from "./animation";
import { CHANGES, KEPT } from "./example-skills";
import { SkillSummary } from "./SkillSummary";

const RESULT = `${KEPT.length} kept, the rest parked`;
const SUMMARY = `Example complete. ${RESULT}. Of the ${KEPT.length} kept, ${CHANGES.map(({ count, label }) => count + " " + label).join(", ")}.`;

export function PileHero({ theme }: { theme: SiteTheme }) {
  const root = useRef<HTMLDivElement>(null);
  const dither = useRef<HTMLDivElement>(null);
  useHeroPointer({ root, vars: dither });
  const canvas = useRef<HTMLCanvasElement>(null);
  const dock = useRef<HTMLButtonElement>(null);
  const animation = useRef<Animation | null>(null);
  const palette = useRef(theme);
  const replay = useRef(false);
  const cleanupRequested = useRef(false);
  const reduced = useReducedMotion();
  const [playback, setPlayback] = useState<Phase | null>(null);
  const phase = playback ?? (reduced ? "clean" : "pile");
  const [announcement, setAnnouncement] = useState("");
  const clean = phase === "clean";
  const landed = clean || phase === "landing";

  useLayoutEffect(() => {
    palette.current = theme;
    animation.current?.repaint(theme === "dark");
  }, [theme]);

  useEffect(() => {
    if (reduced) setPlayback(null);
  }, [reduced]);

  useEffect(() => {
    // Prerendering and reduced motion can show the HTML result without loading the engine.
    if (clean) return;
    let disposed = false;
    void import("./animation")
      .then(({ animatePile }) => {
        if (disposed) return;
        animation.current = animatePile({
          canvas: canvas.current!,
          button: dock.current!,
          dark: palette.current === "dark",
          reduced,
          automatic: !replay.current,
          onPhase(next) {
            setPlayback(next);
            if (next === "clean") setAnnouncement(SUMMARY);
          },
        });
        if (cleanupRequested.current) animation.current.tidy();
      })
      .catch(() => {
        if (!disposed) setPlayback("clean");
      });
    return () => {
      disposed = true;
      animation.current?.destroy();
      animation.current = null;
    };
  }, [clean, reduced]);

  function toggle() {
    if (clean) {
      replay.current = true;
      cleanupRequested.current = false;
      setAnnouncement("");
      setPlayback("pile");
    } else if (reduced) {
      setAnnouncement(SUMMARY);
      setPlayback("clean");
    } else {
      cleanupRequested.current = true;
      animation.current?.tidy();
    }
  }

  const action = clean
    ? reduced
      ? "Show skills before cleanup"
      : "Replay cleanup"
    : "Show cleanup result";
  return (
    <div ref={root} {...stylex.props(heroGlow.baseline, styles.hero)}>
      <HeroDither theme={theme} layerRef={dither} />
      <section className="pile-scene" data-phase={phase === "landing" ? "sorting" : phase}>
        <canvas ref={canvas} className="physical-pile" aria-hidden="true" />
        <div {...stylex.props(siteLayout.container, styles.container)}>
          <div className="pile-copy">
            <h1>{HERO_TITLE}</h1>
            <p {...stylex.props(styles.lede)}>{HERO_SUBLINE}</p>
            <div
              className={["agent-action", stylex.props(heroPartStyles.actions).className].join(" ")}
            >
              <CopyAgentPromptButton />
            </div>
          </div>
          <SkillSummary visible={landed} />
          <Button
            ref={dock}
            className="pile-dock"
            type="button"
            onClick={toggle}
            aria-label={landed ? `${RESULT}. ${action}` : action}
            aria-disabled={phase === "sorting" || phase === "landing"}
          >
            <img
              src="/skill-studio-logo-512.webp"
              width="82"
              height="82"
              draggable={false}
              alt=""
            />
            <span>
              {landed && (
                <span className="skill-count">
                  {RESULT.replace(", ", " · ")}
                  {clean && <RotateCcw size={12} aria-hidden="true" />}
                </span>
              )}
            </span>
          </Button>
          <span aria-live="polite" {...stylex.props(homeSectionStyles.visuallyHidden)}>
            {announcement}
          </span>
        </div>
      </section>
    </div>
  );
}

const styles = stylex.create({
  hero: { position: "relative", isolation: "isolate" },
  container: {
    "--copy-surface": siteTokens.background,
    position: "relative",
    isolation: "isolate",
    pointerEvents: "none",
    display: "flex",
    flexGrow: 1,
  },
  lede: { color: siteTokens.muted, fontSize: siteType.body },
});

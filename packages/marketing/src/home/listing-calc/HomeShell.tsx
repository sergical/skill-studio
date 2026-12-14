import type { ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";

import { AgentLogo } from "@skill-studio/ui";

import { agentBrands } from "../../AgentIcon";
import { BenchmarkSection } from "../BenchmarkSection";
import { ClosingFinale } from "../ClosingFinale";
import { finaleCtaMarker } from "../ClosingFinale.stylex";
import { FaqSection } from "../FaqSection";
import { FirstScanSteps } from "../FirstScanSteps";
import { homeSectionStyles, homeSpacing } from "../HomeSection.stylex";
import type { ThemeToggleOrigin } from "../../site-theme";
import { SiteFooter, SiteHeader, siteLayout } from "../../SiteChrome";
import { TRUST_LINE } from "../../site-links";
import { lightSiteTheme, siteTokens, siteType, type SiteTheme } from "../../SiteTheme.stylex";
import { KineticCalculator } from "./KineticCalculator";
import { HERO_TITLE } from "./hero-copy";
import { DownloadButton, HeaderDownload, SetupLinks } from "./HeroParts";

export interface HomePageProps {
  theme: SiteTheme;
  onToggleTheme: (origin: ThemeToggleOrigin) => void;
}

const MARQUEE = "@media (max-width: 820px) and (prefers-reduced-motion: no-preference)";
const marqueeMove = stylex.keyframes({ to: { transform: "translateX(-50%)" } });

function AgentStrip() {
  return (
    <section {...stylex.props(styles.agentProof)} aria-label="Supported agents">
      <div {...stylex.props(styles.agentTrack)}>
        {[false, true].map((copy) => (
          <ul
            key={String(copy)}
            aria-hidden={copy}
            {...stylex.props(styles.agentList, copy && styles.agentCopy)}
          >
            {agentBrands.map(({ id, name }) => (
              <li key={id} {...stylex.props(stylex.defaultMarker(), styles.agentMark)}>
                <span aria-hidden="true" {...stylex.props(styles.agentIcon)}>
                  <AgentLogo agent={id} size={32} color />
                </span>
                {name}
              </li>
            ))}
          </ul>
        ))}
      </div>
    </section>
  );
}

interface HomeShellProps {
  theme: SiteTheme;
  children: ReactNode;
}

export function HomeShell({ theme, children }: HomeShellProps) {
  return (
    <div id="top" {...stylex.props(siteLayout.page, theme === "light" && lightSiteTheme)}>
      <SiteHeader page="home" sticky cta={<HeaderDownload />} />
      <main id="main">
        <div id="tour">{children}</div>

        <AgentStrip />

        <section id="how-it-works" {...stylex.props(siteLayout.container, styles.anchor)}>
          <FirstScanSteps />
        </section>

        <section
          id="listing"
          {...stylex.props(siteLayout.container, homeSectionStyles.section, styles.anchor)}
        >
          <KineticCalculator />
        </section>

        <section
          id="benchmark"
          {...stylex.props(siteLayout.container, homeSectionStyles.section, styles.anchor)}
        >
          <BenchmarkSection />
        </section>

        <section
          id="faq"
          {...stylex.props(siteLayout.container, homeSectionStyles.section, styles.anchor)}
        >
          <FaqSection />
        </section>
      </main>

      <ClosingFinale theme={theme}>
        <section
          id="download"
          aria-labelledby="download-title"
          {...stylex.props(siteLayout.container, styles.closingSection, styles.anchor)}
        >
          <img
            src="/skill-studio-logo-512.webp"
            alt=""
            width={96}
            height={96}
            {...stylex.props(styles.closingMascot)}
          />
          <h2 id="download-title" {...stylex.props(styles.closingTitle)}>
            {HERO_TITLE}
          </h2>
          <p {...stylex.props(styles.closingCopy)}>{TRUST_LINE}</p>
          <DownloadButton />
          <SetupLinks />
        </section>
        <SiteFooter page="home" />
      </ClosingFinale>
    </div>
  );
}

const styles = stylex.create({
  anchor: { scrollMarginTop: 108 },
  agentProof: {
    borderBlockColor: siteTokens.border,
    borderBlockStyle: "solid",
    borderBlockWidth: 1,
    marginBlock: "clamp(56px, 7vw, 96px)",
    paddingBlock: 28,
    [MARQUEE]: {
      overflow: "hidden",
      maskImage: "linear-gradient(90deg, transparent, black 6%, black 94%, transparent)",
    },
  },
  agentTrack: {
    [MARQUEE]: {
      display: "flex",
      width: "max-content",
      animationName: marqueeMove,
      animationDuration: "20s",
      animationIterationCount: "infinite",
      animationTimingFunction: "linear",
      ":active": { animationPlayState: "paused" },
      "@media (hover: hover)": { ":hover": { animationPlayState: "paused" } },
    },
  },
  agentCopy: { display: { default: "none", [MARQUEE]: "flex" } },
  agentList: {
    display: "flex",
    flexWrap: "wrap",
    justifyContent: "center",
    columnGap: {
      default: "clamp(24px, 5vw, 80px)",
      "@media (max-width: 360px) and (prefers-reduced-motion: reduce)": 12,
    },
    rowGap: 4,
    margin: "0 auto",
    padding: "0 12px",
    maxWidth: {
      default: "none",
      "@media (max-width: 820px) and (prefers-reduced-motion: reduce)": 460,
      "@media (max-width: 450px) and (prefers-reduced-motion: reduce)": 360,
    },
    listStyle: "none",
    [MARQUEE]: {
      flexWrap: "nowrap",
      flexShrink: 0,
      width: "max-content",
      minWidth: "100vw",
      justifyContent: "space-around",
      columnGap: 40,
      paddingInline: 20,
    },
  },
  agentMark: {
    paddingBlock: 8,
    alignItems: "center",
    display: "flex",
    gap: 10,
    fontSize: siteType.body,
    fontWeight: 600,
    whiteSpace: "nowrap",
    "@media (max-width: 540px)": { fontSize: siteType.label, gap: 6 },
  },
  agentIcon: {
    display: "inline-flex",
    color: siteTokens.text,
    transition: "filter 180ms ease-out, transform 200ms cubic-bezier(.2, .8, .2, 1)",
    "@media (hover: hover) and (pointer: fine)": {
      filter: { default: "grayscale(1) brightness(.9)", [stylex.when.ancestor(":hover")]: "none" },
    },
    "@media (hover: hover) and (pointer: fine) and (prefers-reduced-motion: no-preference)": {
      [stylex.when.ancestor(":hover")]: { transform: "translateY(-3px) rotate(-7deg) scale(1.07)" },
    },
  },
  closingSection: {
    alignItems: "center",
    display: "flex",
    flexDirection: "column",
    paddingBlock: homeSpacing.sectionGap,
    textAlign: "center",
  },
  closingMascot: {
    filter: "drop-shadow(0 18px 32px oklch(0.45 0.2 293 / .4))",
    height: "auto",
    marginBottom: 28,
    transform: {
      default: "none",
      "@media (hover: hover) and (pointer: fine)": {
        [stylex.when.anySibling(":hover", finaleCtaMarker)]: "translateY(-6px) rotate(-6deg)",
      },
    },
    transition: {
      default: "transform 300ms cubic-bezier(0.34, 1.56, 0.64, 1)",
      "@media (prefers-reduced-motion: reduce)": "none",
    },
    width: 96,
    "@media (max-width: 600px)": { width: 80 },
  },
  closingTitle: {
    fontSize: "clamp(42px,5vw,68px)",
    letterSpacing: "-.035em",
    lineHeight: 0.98,
    margin: 0,
    maxWidth: "14ch",
    textWrap: "balance",
  },
  closingCopy: {
    color: siteTokens.muted,
    fontSize: siteType.body,
    lineHeight: 1.6,
    margin: "24px 0 30px",
    maxWidth: "48ch",
    textWrap: "balance",
  },
});

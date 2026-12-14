// ============================================================================
// Skill Studio - Site chrome
// Header and footer shared by all marketing pages
// ============================================================================

import type { ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";
import { ArrowUp, Moon, Sun } from "lucide-react";

import { Button } from "@skill-studio/ui";
import { LogoLockup } from "./MarketingBrand";
import { DOCS_URL, GITHUB_REPOSITORY_URL } from "./site-links";
import { siteTokens, siteType } from "./SiteTheme.stylex";

type SitePage = "home" | "docs" | "other";

interface SiteHeaderProps {
  page: SitePage;
  /** The homepage has its own toggle inside the product demo. */
  showThemeToggle?: boolean;
  /** Keeps the header, and its call to action, on screen while the page scrolls. */
  sticky?: boolean;
  cta?: ReactNode;
}

function SiteNavigation({
  page,
  label,
  action,
  children,
}: {
  page: SitePage;
  label: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <nav {...stylex.props(styles.nav)} aria-label={label}>
      <a
        href={page === "home" ? "#how-it-works" : "/#how-it-works"}
        {...stylex.props(styles.navLink, styles.wideLink)}
      >
        How it works
      </a>
      <a
        href={DOCS_URL}
        aria-current={page === "docs" ? "page" : undefined}
        {...stylex.props(styles.navLink, page === "docs" && styles.navLinkCurrent)}
      >
        Docs
      </a>
      {action}
      <div {...stylex.props(styles.utilities)}>
        <a
          href={GITHUB_REPOSITORY_URL}
          target="_blank"
          rel="noreferrer"
          aria-label="Skill Studio on GitHub"
          {...stylex.props(styles.iconLink)}
        >
          <GitHubMark />
        </a>
        {children}
      </div>
    </nav>
  );
}

export function SiteHeader({
  page,
  showThemeToggle = false,
  sticky = false,
  cta,
}: SiteHeaderProps) {
  const header = (
    <header {...stylex.props(siteLayout.container, styles.header, sticky && styles.headerSticky)}>
      <a href="#main" {...stylex.props(styles.skipLink)}>
        Skip to content
      </a>
      <LogoLockup href={page === "home" ? "#top" : "/"} compact />
      <SiteNavigation
        page={page}
        label="Main navigation"
        action={
          cta ?? (
            <a href="/#download" {...stylex.props(styles.navLink, styles.wideLink)}>
              Download
            </a>
          )
        }
      >
        {showThemeToggle && <ThemeToggle />}
      </SiteNavigation>
    </header>
  );
  return sticky ? <div {...stylex.props(styles.stickyBar)}>{header}</div> : header;
}

// lucide-react dropped its brand icons, so the GitHub mark is drawn here.
function GitHubMark() {
  return (
    <svg aria-hidden="true" viewBox="0 0 16 16" width="18" height="18" fill="currentColor">
      <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0 0 16 8c0-4.42-3.58-8-8-8Z" />
    </svg>
  );
}

// The page markup is prerendered without knowing the theme, so both icons ship and
// marketing-site.css shows the one that matches <html data-site-theme>.
function ThemeToggle() {
  return (
    <Button
      type="button"
      data-theme-toggle=""
      aria-label="Switch between light and dark theme"
      {...stylex.props(styles.iconLink)}
    >
      <Moon aria-hidden="true" size={16} data-theme-icon="dark" />
      <Sun aria-hidden="true" size={16} data-theme-icon="light" />
    </Button>
  );
}

interface SiteFooterProps {
  page: SitePage;
}

export function SiteFooter({ page }: SiteFooterProps) {
  return (
    <footer {...stylex.props(siteLayout.container, styles.footer)}>
      <LogoLockup href={page === "home" ? "#top" : "/"} compact />
      <SiteNavigation page={page} label="Footer navigation">
        <a href="#top" aria-label="Back to top" {...stylex.props(styles.iconLink)}>
          <ArrowUp size={18} aria-hidden="true" />
        </a>
      </SiteNavigation>
    </footer>
  );
}

export const siteLayout = stylex.create({
  page: {
    backgroundColor: siteTokens.background,
    color: siteTokens.text,
    minHeight: "100dvh",
    overflow: "clip",
  },
  container: {
    boxSizing: "border-box",
    marginInline: "auto",
    maxWidth: 1280,
    paddingInline: 28,
    width: "100%",
    "@media (max-width: 600px)": { paddingInline: 20 },
  },
});

const HOVER = "@media (hover: hover) and (pointer: fine)";

const styles = stylex.create({
  skipLink: {
    backgroundColor: siteTokens.text,
    borderRadius: 8,
    color: siteTokens.background,
    fontSize: siteType.label,
    fontWeight: 620,
    left: -9999,
    padding: "8px 14px",
    position: "fixed",
    textDecoration: "none",
    top: 12,
    zIndex: 100,
    ":focus-visible": { left: 16 },
  },
  header: {
    alignItems: "center",
    display: "flex",
    justifyContent: "space-between",
    paddingBlock: 22,
    "@media (max-width: 700px)": { paddingBlock: 16 },
  },
  headerSticky: {
    paddingBlock: 12,
    "@media (max-width: 700px)": { paddingBlock: 10 },
    "@media (max-width: 359px)": { paddingInline: 12 },
  },
  stickyBar: {
    backgroundColor: siteTokens.background,
    borderBottomColor: siteTokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    position: "sticky",
    top: 0,
    zIndex: 40,
  },
  nav: {
    "--nav-gap": { default: "26px", "@media (max-width: 700px)": "20px" },
    display: "flex",
    alignItems: "center",
    gap: "var(--nav-gap)",
  },
  utilities: { display: "flex", marginInline: -10 },
  wideLink: { "@media (max-width: 700px)": { display: "none" } },
  navLink: {
    alignItems: "center",
    color: siteTokens.muted,
    display: "inline-flex",
    fontSize: siteType.label,
    marginInline: -8,
    minHeight: 44,
    minWidth: 44,
    justifyContent: "center",
    padding: "0 8px",
    textDecoration: "none",
    transition: "color 150ms ease",
    [HOVER]: { ":hover": { color: siteTokens.text } },
  },
  navLinkCurrent: { color: siteTokens.text },
  iconLink: {
    alignItems: "center",
    backgroundColor: "transparent",
    borderRadius: 10,
    borderWidth: 0,
    color: siteTokens.muted,
    cursor: "pointer",
    display: "inline-flex",
    flexShrink: 0,
    height: 44,
    justifyContent: "center",
    padding: 0,
    width: 44,
    transition:
      "color 150ms ease, background-color 150ms ease, transform 120ms cubic-bezier(0.23,1,0.32,1)",
    [HOVER]: { ":hover": { color: siteTokens.text, backgroundColor: siteTokens.surface } },
    ":focus-visible": { outline: `2px solid ${siteTokens.muted}`, outlineOffset: -2 },
    "@media (prefers-reduced-motion: no-preference)": {
      ":active:not(:focus-visible)": { transform: "scale(.97)" },
    },
  },
  footer: {
    alignItems: "center",
    borderTopColor: siteTokens.border,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    display: "flex",
    justifyContent: "space-between",
    paddingBlock: 28,
    paddingBottom: "max(28px, env(safe-area-inset-bottom))",
  },
});

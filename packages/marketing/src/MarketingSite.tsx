import { useEffect, useLayoutEffect, useState } from "react";
import { flushSync } from "react-dom";

import type { ThemeToggleOrigin } from "./site-theme";
import {
  applySiteTheme,
  currentSiteTheme,
  onSystemThemeChange,
  rememberSiteTheme,
  rememberedSiteTheme,
  transitionSiteTheme,
} from "./site-theme";
import type { SiteTheme } from "./SiteTheme.stylex";
import { HomePage } from "./home/listing-calc/HomePage";

export function MarketingSite() {
  // Match the prerender on the first render. The head script has already
  // put the visitor's palette on <html> before the browser paints.
  const [theme, setTheme] = useState<SiteTheme>("dark");
  const [isSystemTheme, setIsSystemTheme] = useState(true);

  useLayoutEffect(() => {
    setTheme(currentSiteTheme());
    delete document.getElementById("root")!.dataset.prerendered;
  }, []);

  useEffect(() => {
    if (!isSystemTheme || rememberedSiteTheme() !== null) return;
    return onSystemThemeChange((next) => {
      applySiteTheme(next);
      setTheme(next);
    });
  }, [isSystemTheme]);

  const toggleTheme = (origin: ThemeToggleOrigin) => {
    const nextTheme = theme === "dark" ? "light" : "dark";
    rememberSiteTheme(nextTheme);
    transitionSiteTheme(origin, () =>
      flushSync(() => {
        setIsSystemTheme(false);
        setTheme(nextTheme);
        applySiteTheme(nextTheme);
      }),
    );
  };

  return <HomePage theme={theme} onToggleTheme={toggleTheme} />;
}

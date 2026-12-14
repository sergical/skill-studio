import { useEffect, useRef, useState } from "react";
import type { HomePageProps } from "./HomeShell";

export function DesktopDemo({ theme, onToggleTheme }: HomePageProps) {
  const frame = useRef<HTMLIFrameElement>(null);
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    // Native lazy loading fetches this entire desktop app several screens
    // ahead. Load once the app itself, not just the tab strip, comes into view.
    const observer = new IntersectionObserver(([entry]) => {
      if (entry.isIntersecting) {
        observer.disconnect();
        setVisible(true);
      }
    });
    observer.observe(frame.current!);
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    const iframe = frame.current!;
    let doc: Document | null = null;
    const selector = 'nav button[aria-label^="Switch to "][aria-label$=" theme"]';
    function reveal(toggle: Element | null) {
      const box = iframe.getBoundingClientRect();
      const icon = toggle?.getBoundingClientRect();
      onToggleTheme({
        x: box.left + (icon ? icon.left + icon.width / 2 : box.width / 2),
        y: box.top + (icon ? icon.top + icon.height / 2 : box.height / 2),
      });
    }
    // Capture the old page and app together. The app follows the page's
    // theme during the transition, before the new snapshot is taken.
    function click(event: MouseEvent) {
      const toggle = doc?.querySelector(selector);
      if (!toggle || !event.composedPath().includes(toggle)) return;
      event.stopPropagation();
      reveal(toggle);
    }
    function bind() {
      doc?.removeEventListener("click", click, true);
      doc = iframe.contentDocument;
      doc?.addEventListener("click", click, true);
    }
    function shortcut() {
      reveal(doc?.querySelector(selector) ?? null);
    }
    bind();
    iframe.addEventListener("load", bind);
    window.addEventListener("demo-theme", shortcut);
    return () => {
      doc?.removeEventListener("click", click, true);
      iframe.removeEventListener("load", bind);
      window.removeEventListener("demo-theme", shortcut);
    };
  }, [onToggleTheme]);
  return (
    <div className="desktop-demo">
      <iframe
        ref={frame}
        style={{ colorScheme: theme }}
        title="Skill Studio desktop app"
        src={visible ? "/demo/index.html?returning=1&fullscreen=1" : undefined}
      />
    </div>
  );
}

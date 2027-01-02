// ============================================================================
// Notices - The stack of toasts in the sidebar's empty space. Results pile up
// with the newest in front. A warning or a failure is never under the pile:
// while one is there, the stack is open.
// ============================================================================

import { Toaster, useSonner } from "sonner";
import { useUsageNotice } from "../../hooks/useUsageNotice";
import type { ResolvedTheme } from "../../lib/theme";

const PILE = 3;

export function Notices({ theme }: { theme: ResolvedTheme }) {
  const { toasts } = useSonner();
  useUsageNotice(toasts.map((toast) => toast.id));
  // Newest first, as Sonner draws them.
  const lastProblem = toasts
    .map(({ type }) => type === "error" || type === "warning")
    .lastIndexOf(true);
  return (
    <Toaster
      // In the sidebar's empty space: over the page, a toast takes the click meant for the
      // switch under it.
      position="bottom-left"
      offset={{ left: 8, bottom: 40 }}
      theme={theme}
      expand={lastProblem >= 0 && toasts.length > 1}
      visibleToasts={Math.max(PILE, lastProblem + 1)}
      toastOptions={{
        style: {
          background: "var(--color-bg-elevated)",
          borderColor: "var(--color-border)",
          color: "var(--color-text-primary)",
        },
        classNames: {
          description: "select-text !text-text-secondary",
        },
      }}
    />
  );
}

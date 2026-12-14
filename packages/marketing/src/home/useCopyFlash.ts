import { useEffect, useRef, useState } from "react";

/**
 * Copies text to the clipboard; `copiedText` holds what was copied for a moment after a copy
 * succeeds, so a control that copies different text can tell whether its own text was copied.
 */
export function useCopyFlash() {
  const [copiedText, setCopiedText] = useState<string | null>(null);
  const timer = useRef(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const copy = (text: string, onResult?: (success: boolean) => void) => {
    const finish = (success: boolean) => {
      window.clearTimeout(timer.current);
      setCopiedText(success ? text : null);
      if (success) timer.current = window.setTimeout(() => setCopiedText(null), 1500);
      onResult?.(success);
    };
    if (!navigator.clipboard) return finish(false);
    void navigator.clipboard.writeText(text).then(
      () => finish(true),
      () => finish(false),
    );
  };
  return { copied: copiedText !== null, copiedText, copy };
}

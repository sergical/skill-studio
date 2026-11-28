// ============================================================================
// TooltipControl - the app's plain-text tooltip: a few words, or one line per
// `TooltipLine`. It is RichTooltip with a text body, so it shares the shell,
// the one provider at the app root (500ms before the first tooltip, none for
// the next one within 300ms) and, inside a `RichTooltipScope`, the list's one
// tooltip instance.
// ============================================================================

import { Kbd } from "@skill-studio/ui";
import { RichTooltip } from "./RichTooltip";

/** One line of a tooltip's body - a plain string, or a mono line (a path or a target) - see status-spec.md's fixed tooltip shape. */
export type TooltipLine = string | { text: string; mono: true };

interface TooltipControlProps {
  /** A single block of text (wraps, preserves its own line breaks), or one block per `TooltipLine`. */
  content: string | TooltipLine[];
  /** The command's keyboard shortcut, e.g. `["⌘", "N"]` - rendered as one `Kbd` per glyph after the text. */
  shortcut?: string[];
  children: React.ReactElement;
}

/** Wraps `children` (the trigger) with a text-only tooltip. */
export function TooltipControl({ content, shortcut, children }: TooltipControlProps) {
  // A path never wraps: a mono line sets the tooltip's width instead of the 260px cap.
  const hasMono = Array.isArray(content) && content.some((line) => "text" in Object(line));
  return (
    <RichTooltip
      content={
        <span className={`flex items-center gap-1.5 ${hasMono ? "" : "max-w-65"}`}>
          <span className="flex flex-col items-start gap-0.5">
            {Array.isArray(content) ? (
              content.map((line) => {
                // `Object(line)` boxes a string primitive into a `String` wrapper, so `"text" in`
                // it never throws - it's just false for a plain line and true for a mono line.
                const isMono = "text" in Object(line);
                // SAFETY: `isMono` tells the two members of `TooltipLine` apart: only the mono line
                // has `text`, and the other member is a string.
                const text = isMono ? (line as { text: string }).text : (line as string);
                return (
                  <span
                    key={text}
                    className={`block ${isMono ? "select-text font-mono whitespace-nowrap" : "whitespace-pre-line"}`}
                  >
                    {text}
                  </span>
                );
              })
            ) : (
              <span className="block whitespace-pre-line">{content}</span>
            )}
          </span>
          {shortcut && (
            <span className="flex shrink-0 items-center gap-0.5">
              {shortcut.map((key) => (
                <Kbd key={key}>{key}</Kbd>
              ))}
            </span>
          )}
        </span>
      }
    >
      {children}
    </RichTooltip>
  );
}

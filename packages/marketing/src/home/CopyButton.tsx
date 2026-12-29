import * as stylex from "@stylexjs/stylex";
import { Button } from "@skill-studio/ui";
import { Check, Copy } from "lucide-react";

import { siteTokens, siteType } from "../SiteTheme.stylex";
import { homeSectionStyles } from "./HomeSection.stylex";
import { useCopyFlash } from "./useCopyFlash";

import type { CopyCount } from "../site-click-counts";

interface CopyButtonProps {
  command: string;
  countAs: CopyCount;
  label?: string;
  descriptionId?: string;
}

export function CopyButton({ command, countAs, label, descriptionId }: CopyButtonProps) {
  const { copiedText, copy } = useCopyFlash();
  const copied = copiedText === command;
  const target = label ?? command;
  return (
    <Button
      type="button"
      onClick={() => copy(command)}
      data-copy-count={countAs}
      aria-describedby={descriptionId}
      aria-label={`${copied ? "Copied" : "Copy"} ${target}`}
      {...stylex.props(
        styles.cmdButton,
        Boolean(label) && styles.toolbar,
        copied && styles.cmdButtonCopied,
      )}
    >
      {label ? (
        <span>{copied ? "Copied" : "Copy " + label}</span>
      ) : (
        <code {...stylex.props(homeSectionStyles.code, styles.cmdText)}>{command}</code>
      )}
      <span aria-hidden="true" {...stylex.props(styles.cmdIcon)}>
        {copied ? <Check size={15} /> : <Copy size={15} />}
      </span>
      <span aria-live="polite" {...stylex.props(homeSectionStyles.visuallyHidden)}>
        {copied ? "Copied" : ""}
      </span>
    </Button>
  );
}

const HOVER = "@media (hover: hover) and (pointer: fine)";
const styles = stylex.create({
  cmdButton: {
    alignItems: "center",
    backgroundColor: siteTokens.background,
    borderColor: { default: siteTokens.border, [HOVER]: { ":hover": siteTokens.muted } },
    borderRadius: 9,
    borderStyle: "solid",
    borderWidth: 1,
    color: siteTokens.text,
    cursor: "pointer",
    display: "inline-flex",
    fontFamily: "inherit",
    fontSize: siteType.label,
    fontWeight: 400,
    gap: 8,
    maxWidth: "100%",
    minHeight: 44,
    minWidth: 0,
    padding: "8px 10px 8px 12px",
    transition: "background-color 150ms ease, border-color 150ms ease, color 150ms ease",
    ":active": { backgroundColor: siteTokens.surface },
    ":focus-visible": { outline: `2px solid ${siteTokens.muted}`, outlineOffset: 2 },
  },
  toolbar: {
    backgroundColor: "transparent",
    borderColor: "transparent",
    color: "inherit",
    flexShrink: 0,
    fontSize: siteType.label,
    fontWeight: 550,
    paddingInline: 6,
    [HOVER]: { ":hover": { backgroundColor: "oklch(1 0 0 / .08)", borderColor: "transparent" } },
    ":active": { backgroundColor: "oklch(1 0 0 / .12)" },
  },
  cmdButtonCopied: {
    borderColor: { default: siteTokens.success, [HOVER]: { ":hover": siteTokens.success } },
    color: siteTokens.success,
  },
  cmdText: {
    fontSize: "inherit",
    textAlign: "start",
    overflowWrap: "anywhere",
    whiteSpace: "normal",
  },
  cmdIcon: { display: "inline-flex", flexShrink: 0 },
});

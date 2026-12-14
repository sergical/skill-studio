import type { ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";
import { ChevronDown } from "lucide-react";

import { siteTokens, siteType } from "../SiteTheme.stylex";
import { closeDisclosureWithMotion } from "./disclosure-close";
import { homeSectionStyles as section } from "./HomeSection.stylex";

interface DisclosureProps {
  label: ReactNode;
  children: ReactNode;
}

export function Disclosure({ label, children }: DisclosureProps) {
  return (
    <details {...stylex.props(stylex.defaultMarker(), section.disclosure)}>
      <summary onClick={closeDisclosureWithMotion} {...stylex.props(styles.summary)}>
        {label}
        <ChevronDown
          aria-hidden="true"
          size={16}
          {...stylex.props(section.disclosureChevron, styles.chevron)}
        />
      </summary>
      <div {...stylex.props(section.disclosureClip)}>{children}</div>
    </details>
  );
}

const HOVER = "@media (hover: hover) and (pointer: fine)";

const styles = stylex.create({
  summary: {
    borderTopColor: siteTokens.border,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    alignItems: "center",
    color: siteTokens.text,
    cursor: "pointer",
    display: "flex",
    fontSize: siteType.body,
    fontWeight: 600,
    gap: 12,
    justifyContent: "space-between",
    lineHeight: 1.5,
    listStyle: "none",
    minHeight: 68,
    padding: "18px 0",
    ":focus-visible": {
      outlineColor: siteTokens.muted,
      outlineOffset: 4,
      outlineStyle: "solid",
      outlineWidth: 2,
    },
  },
  chevron: {
    color: {
      default: siteTokens.muted,
      [HOVER]: { [stylex.when.ancestor(":hover")]: siteTokens.accent },
    },
  },
});

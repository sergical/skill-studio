import type { ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";

import { homeSectionStyles } from "./HomeSection.stylex";

export function MetaLink({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a href={href} {...stylex.props(homeSectionStyles.textLink)}>
      {children}
    </a>
  );
}

import { AgentLogo } from "@skill-studio/ui";
import type { AgentId } from "@skill-studio/lib";

interface HarnessIconProps {
  harness: AgentId | "shared";
  size?: number;
  /** Dims the icon via a color token (not opacity) for a disabled/parked deployment. */
  muted?: boolean;
}

export { agentIdFromDeploymentLabel as harnessIdFromLabel } from "@skill-studio/lib";

export function HarnessIcon({ harness, size: sizeProp, muted: mutedProp }: HarnessIconProps) {
  const size = sizeProp ?? 16;
  const muted = mutedProp ?? false;
  // `data-harness-icon` lets a container animate just the harness marks inside
  // it (see the shared-folder rows in `SkillSharedFolderGroup`) without
  // catching the lucide icons and chips that sit in the same rows.
  return (
    <span
      data-harness-icon=""
      className="inline-flex"
      style={muted ? { color: "var(--color-icon-muted)" } : undefined}
    >
      <AgentLogo agent={harness} size={size} />
    </span>
  );
}

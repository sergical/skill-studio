import * as stylex from "@stylexjs/stylex";
import { agentDisplayName } from "@skill-studio/lib/agent-setup";
import { AgentLogo } from "@skill-studio/ui";

const ids = {
  claude: "claude-code",
  codex: "codex",
  opencode: "opencode",
  pi: "pi",
  cursor: "cursor",
  grok: "grok-build",
} as const;

export type AgentId = keyof typeof ids;

export const agentLabels = {
  claude: agentDisplayName(ids.claude),
  codex: agentDisplayName(ids.codex),
  opencode: agentDisplayName(ids.opencode),
  pi: agentDisplayName(ids.pi),
  cursor: agentDisplayName(ids.cursor),
  grok: agentDisplayName(ids.grok),
} satisfies Record<AgentId, string>;

export function AgentIcon({
  agent,
  size = 16,
  color,
}: {
  agent: AgentId;
  size?: number;
  color?: boolean;
}) {
  return (
    <span
      role="img"
      title={agentLabels[agent]}
      aria-label={agentLabels[agent]}
      {...stylex.props(styles.root)}
    >
      <AgentLogo agent={ids[agent]} size={size} color={color} />
    </span>
  );
}

export const agentBrands = [
  { id: ids.claude, name: agentLabels.claude },
  { id: ids.codex, name: agentLabels.codex },
  { id: ids.opencode, name: agentLabels.opencode },
  { id: ids.pi, name: agentLabels.pi },
  { id: ids.cursor, name: "Grok Build" },
];

const styles = stylex.create({
  root: { display: "inline-flex", flexShrink: 0 },
});

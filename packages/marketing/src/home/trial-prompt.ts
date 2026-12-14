import { CLI_COMMAND_PREFIX } from "@skill-studio/lib/agent-setup";

import { SITE_URL } from "../site-links";

export const TRIAL_PROMPT = `On macOS with Node 18+, run \`SKILL_STUDIO_TELEMETRY=0 ${CLI_COMMAND_PREFIX} diagnose --json --project "$PWD"\` (exit 1 with findings is OK). Replace \`diagnose --json\` with \`usage\` then \`outdated --json --fields currency,error\`. Suggest one fix, update or skill to park with evidence. Missing history means unknown. Nothing actionable? Repeat with \`listing --for-project "$PWD"\` to show what fits. No skills or can't run? Explain why and offer the demo at ${SITE_URL}#product. Ask before changes.`;

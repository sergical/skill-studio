// Selected from the skills.sh all-time leaderboard (December 2026).
// These are example local links, versions and usage, not ratings of the published skills.
export const KEPT = [
  { name: "find-skills", result: "fixed" },
  { name: "agent-browser", result: "fixed" },
  { name: "code-review", result: "updated" },
  { name: "grill-me", result: "fixed" },
  { name: "frontend-design", result: "updated" },
  { name: "handoff", result: "fixed" },
  { name: "ui-ux-pro-max", result: "fixed" },
  { name: "skill-creator", result: "updated" },
  { name: "copywriting", result: "fixed" },
  { name: "webapp-testing", result: "updated" },
  { name: "prototype", result: "fixed" },
  { name: "figma", result: "updated" },
] as const;

export const CHANGES = (["fixed", "updated"] as const).map((result) => ({
  result,
  label: result === "fixed" ? "broken links fixed" : "updates applied",
  count: KEPT.filter((skill) => skill.result === result).length,
}));

// The canvas and the final row hand off one pair at a time after impact.
export function landingDelay(index: number) {
  return Math.floor(index / 2) * 45;
}

export type SkillKind = "broken" | "outdated" | "idle";

export const unused = `
  design-mobile-apps hyperframes media-use grill-with-docs tdd triage ui-taste
  ai-video-generation ai-image-generation ai-avatar-video domain-modeling codebase-design
  teach diagnosing-bugs lark-doc lark-sheets lark-wiki lark-calendar web-design-guidelines
  implement ask-matt to-spec ai-music video-edit image-to-video to-tickets wayfinder
  research azure-diagnostics azure-ai azure-deploy azure-storage azure-messaging
  azure-compute azure-upgrade wizard caveman writing-for-agents slideshow wait-what
  setup-pre-commit writing-beats writing-shape writing-fragments scaffold-exercises
  remotion-render remotion-create remotion-captions loop-me remotion-docs remotion-maps
  emil-design-eng motion-graphics impeccable prisma-client-api prisma-cli prisma-postgres
  brainstorming caveman-commit retro nano-banana-2 implement-spec image-edit flux-kontext
  gpt-image-edit embedded-captions pr-to-video style-sampling minimalist-ui ios-design
  codex-pet website-builder gpt-taste video-inpainting image-inpainting lipsync video-extend
  relight brandkit supabase image-to-code review-animations apple-design analyze-project
  safe-debug explore-code systematic-debugging orchestration azure-cost to-prd
  improve-animations to-issues writing-plans neon-postgres using-superpowers animate
  pick-ui-library executing-plans seo-audit pptx shadcn writing-skills using-git-worktrees
  ui-design pdf playwright-cli animate-expo computer-use docx diagnose deploy-to-vercel
  write-swift sentry-cli write-a-skill zoom-out xlsx design-an-interface content-strategy
  marketing-psychology firebase-basics qa mobile-native chief-of-staff obsidian-vault
  edit-article ai-seo cloudflare copy-editing programmatic-seo break-ui marketing-ideas
  wrangler anti-prose-slop ad-creative cold-email mcp-builder web-perf durable-objects
  site-architecture safe-refactor image-to-ui canvas-design investigate-first security-audit
  surgical-patch migration agents-sdk churn-prevention sales-enablement customer-research
  web-search agent-tools brand-guidelines convex notion-api product-marketing review-loop
  analytics gsap-core theme-factory doc-coauthoring pricing schema launch emails
  algorithmic-art firecrawl ab-testing obsidian-markdown onboarding browser-use gsap-react
  referrals signup marketing-plan turborepo internal-comms prospecting context-engineering
  claude-api choreograph slack-gif-creator interview-me polish json-canvas expo-dev-client
`
  .trim()
  .split(/\s+/);

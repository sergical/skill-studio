// Five featured skills plus the top seven at https://skills.sh/trending on 2026-12-14.
// Pair long and short names so the two-column phone layout fits.
// These are example local links, versions and usage, not ratings of the published skills.
export const KEPT = [
  { name: "emil-design-eng", result: "fixed" },
  { name: "setup-pstack", result: "fixed" },
  { name: "ai-video-generation", result: "updated" },
  { name: "grilling", result: "fixed" },
  { name: "design-mobile-apps", result: "updated" },
  { name: "effect-ts", result: "fixed" },
  { name: "ai-avatar-video", result: "fixed" },
  { name: "find-skills", result: "updated" },
  { name: "ai-image-generation", result: "fixed" },
  { name: "ui-sdk", result: "updated" },
  { name: "twitter-automation", result: "fixed" },
  { name: "agent-browser", result: "updated" },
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
  frontend-design hyperframes media-use grill-with-docs tdd triage ui-taste
  code-review ui-ux-pro-max skill-creator handoff domain-modeling codebase-design
  teach diagnosing-bugs lark-doc lark-sheets lark-wiki lark-calendar web-design-guidelines
  implement ask-matt to-spec ai-music video-edit image-to-video to-tickets wayfinder
  research azure-diagnostics azure-ai azure-deploy azure-storage azure-messaging
  azure-compute azure-upgrade wizard caveman writing-for-agents slideshow wait-what
  setup-pre-commit writing-beats writing-shape writing-fragments scaffold-exercises
  remotion-render remotion-create remotion-captions loop-me remotion-docs remotion-maps
  prototype copywriting webapp-testing figma motion-graphics impeccable
  prisma-client-api prisma-cli prisma-postgres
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

// ============================================================================
// Skill Studio - Source Map Paths
// Sentry names each stack frame after its source map's `sourceRoot` plus the
// `sources` entry. A bundler writes those relative to the folder it built in,
// so a build in a temp folder put that folder in every frame and Sentry linked
// none of them to GitHub. This names each source by its path in the
// repository, with a leading slash ("/apps/server/src/worker.ts"), whatever
// folder the build ran in. The declared code mappings link that path to GitHub.
//
// Usage: node scripts/sentry/source-map-paths.ts <folder with .map files>
// ============================================================================

import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = fileURLToPath(new URL("../..", import.meta.url));

/** The repository path of `source`, which a map in `mapDir` names relative to
 * its `sourceRoot`. A source outside the repository keeps its original name. */
export function repoSourcePath(source: string, mapDir: string, sourceRoot: string): string {
  const inRepo = relative(REPO_ROOT, resolve(mapDir, sourceRoot, source));
  if (inRepo.startsWith("..") || isAbsolute(inRepo)) return source;
  return `/${inRepo.split(sep).join("/")}`;
}

/** Rewrites every `.map` file directly in `dir` to repository paths. */
export function rewriteSourceMaps(dir: string): string[] {
  const rewritten = [];
  for (const file of readdirSync(dir)) {
    if (!file.endsWith(".map")) continue;
    const path = join(dir, file);
    const map = JSON.parse(readFileSync(path, "utf8"));
    const sourceRoot = map.sourceRoot ?? "";
    map.sources = map.sources.map((source: string) => repoSourcePath(source, dir, sourceRoot));
    map.sourceRoot = "";
    writeFileSync(path, JSON.stringify(map));
    rewritten.push(file);
  }
  return rewritten;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const dir = process.argv[2];
  if (!dir) throw new Error("Usage: node scripts/sentry/source-map-paths.ts <dir>");
  if (rewriteSourceMaps(resolve(dir)).length === 0) throw new Error(`No source maps in ${dir}`);
}

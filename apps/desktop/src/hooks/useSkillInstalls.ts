// ============================================================================
// Skill Studio - useSkillInstalls
// The cached skills.sh install count for one installed skills-sh skill.
// ============================================================================

import { useEffect, useState } from "react";
import type { InstalledSkill } from "@skill-studio/lib";
import { hasSkillsShSource } from "../components/SkillDetail/skill-source-line";
import { getInstallCounts } from "../lib/skill-api";

/** The install count, or null until it loads and when it is unknown or offline. */
export function useSkillInstalls(skill: InstalledSkill): number | null {
  const { name, source } = skill;
  const eligible = hasSkillsShSource(skill);
  const id = `${source}/${name}`;
  const [count, setCount] = useState<{ id: string; installs: number } | null>(null);
  useEffect(() => {
    if (!eligible) return;
    let cancelled = false;
    getInstallCounts([{ source, name }])
      .then(([result]) => {
        if (!cancelled)
          setCount(result?.installs != null ? { id, installs: result.installs } : null);
      })
      // The native command records the failure. Clear any prior count for this view.
      .catch(() => {
        if (!cancelled) setCount(null);
      });
    return () => {
      cancelled = true;
    };
  }, [eligible, source, name, id]);
  return count?.id === id ? count.installs : null;
}

// ============================================================================
// SkillEvalScores - How agents did on the skill's own test cases, with and
// without it, one row per model. Drawn only when `skill-studio eval --save`
// kept scores for this skill.
// ============================================================================

import { useEffect, useRef, useState } from "react";
import { useAppStore } from "../../store/appStore";
import { PageSection } from "../Shell/PageSection";
import type { EvalScore } from "@skill-studio/lib";

/** Mount with a key of `name` and `path`, so one copy never shows another's scores. */
interface SkillEvalScoresProps {
  name: string;
  /** Folder of the copy on screen. Scores say if they are for its text. */
  path: string;
  /** Changes when the skills are read again, such as after Sync. */
  skillsRevision?: number;
}

const day = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeZone: "UTC" });

export function SkillEvalScores({ name, path, skillsRevision }: SkillEvalScoresProps) {
  const [scores, setScores] = useState<EvalScore[]>([]);
  const readScores = useAppStore((s) => s.readEvalScores);
  const asked = useRef(skillsRevision);
  useEffect(() => {
    asked.current = skillsRevision;
    const show = (found: EvalScore[]) => {
      // A read for an older revision can finish last.
      if (asked.current === skillsRevision) setScores(found);
    };
    // The page works without them, and `skill-studio show` says what is wrong.
    readScores(name, path).then(show, () => show([]));
  }, [name, path, skillsRevision, readScores]);
  if (scores.length === 0) return null;
  return (
    <PageSection title="Eval scores" meta="Average over the test cases, from 0 to 1">
      <table aria-label="Eval scores" className="w-full border-collapse text-small tabular-nums">
        <thead>
          <tr className="h-8 border-b border-border-subtle">
            <th className="text-left font-medium">Model</th>
            <th className="w-24 text-right font-medium">With skill</th>
            <th className="w-24 text-right font-medium">Without</th>
            <th className="w-16 text-right font-medium">Cases</th>
            <th className="w-28 text-right font-medium">Ran</th>
          </tr>
        </thead>
        <tbody>
          {scores.map((score) => (
            <tr key={score.model} className="h-8">
              <th className="text-left font-normal wrap-anywhere">
                {score.model}
                {!score.same_text && (
                  <span className="text-text-secondary"> · another version was tested</span>
                )}
              </th>
              <td className="text-right">{score.with_skill.toFixed(2)}</td>
              <td className="text-right">{score.without_skill.toFixed(2)}</td>
              <td className="text-right">{score.cases}</td>
              <td className="text-right">{day.format(new Date(score.ran_on))}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </PageSection>
  );
}

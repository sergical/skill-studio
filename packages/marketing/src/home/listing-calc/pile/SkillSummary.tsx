import { ArrowUpCircle, Wrench } from "lucide-react";

import { CHANGES, KEPT, landingDelay } from "./example-skills";

const icons = { fixed: Wrench, updated: ArrowUpCircle };

export function SkillSummary({ visible }: { visible: boolean }) {
  return (
    <div className="skill-result" aria-hidden={!visible}>
      <ul className="active-skills" aria-label="Kept skills">
        {KEPT.map(({ name, result }, index) => {
          const Icon = icons[result];
          return (
            <li
              key={name}
              aria-label={name + ", " + result}
              style={{ animationDelay: landingDelay(index) + "ms" }}
            >
              <Icon aria-hidden="true" size={15} strokeWidth={2.5} />
              {name}
            </li>
          );
        })}
      </ul>
      <ul className="skill-status" aria-label="Changes to kept skills">
        {CHANGES.map(({ result, count, label }) => {
          const Icon = icons[result];
          return (
            <li key={result}>
              <Icon aria-hidden="true" size={15} />
              {count} {label}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

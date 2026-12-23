import type { ReactNode } from "react";
import { Archive, Check, ChevronRight, Clock3, Eye, SlidersHorizontal } from "lucide-react";
import { agentDisplayName, formatCount } from "@skill-studio/lib";
import type { SkillSnapshot } from "@skill-studio/lib";
import { Button, cn } from "@skill-studio/ui";
import { requestUsageComparison } from "../../hooks/useStoreReports";
import { inReview, useUsageReview } from "../../hooks/useUsageReview";
import type { ReviewGroup } from "../../hooks/useUsageReview";
import { plural } from "./home-asks";

interface HomeUsageProps {
  snapshot: SkillSnapshot;
  names: string[];
  agents: string[];
  active: boolean;
  mixed: boolean;
  open: (group: ReviewGroup) => void;
  options: ReactNode;
  check: ReactNode;
  preview: ReactNode;
}

export function HomeUsage({
  snapshot,
  names,
  agents,
  active,
  mixed,
  open,
  options,
  check,
  preview,
}: HomeUsageProps) {
  const { answers, pending, warning } = useUsageReview(snapshot, active, agents);
  const rows = (group: ReviewGroup) => names.filter((n) => inReview(group, answers.get(n)));
  const actions = rows("action").length;
  const keep = rows("keep");
  const wait = rows("wait");
  const missing = names.length - actions - keep.length - wait.length;
  const recent = wait.length > 0 && wait.every((n) => (answers.get(n)?.days_here ?? Infinity) < 30);
  const linked =
    keep.length === names.length && keep.every((n) => answers.get(n)?.linked_from?.length);
  const source = agents.length === 1 ? agentDisplayName(agents[0]) : "your selected agents";
  const userAgents = (n: string) =>
    Object.entries(answers.get(n)?.agents ?? {}).flatMap(([id, a]) =>
      a.uses > 0 && id !== agents[0] ? [id] : [],
    );
  const elsewhere = agents.length === 1 && names.every((n) => userAgents(n).length > 0);
  const other = elsewhere ? [...new Set(names.flatMap(userAgents))] : [];
  const count = formatCount(names.length);
  const onlyNew = recent && wait.length === names.length;
  const heading = elsewhere
    ? count + " unused by " + source
    : linked
      ? "Keep " + plural(names.length, "skill")
      : onlyNew
        ? "Too early to suggest changes"
        : plural(names.length, "unused skill");
  const reason = elsewhere
    ? (other.length === 1 ? agentDisplayName(other[0]) : "Other agents") +
      " used " +
      (names.length === 1 ? "this skill" : "all " + count) +
      " in the last 30 days."
    : linked
      ? "Other skills link to " + (names.length === 1 ? "it." : "them.")
      : onlyNew
        ? "Added less than 30 days ago."
        : "No recorded use by " +
          source +
          " in 30 days." +
          (!pending && !warning && !missing ? " Suggestions consider all agents." : "");
  const descriptions = rows("description");
  const id = answers.get(descriptions[0])?.advice_agent;
  const nameOnly =
    id &&
    descriptions.every((n) => {
      const a = answers.get(n);
      return a?.advice_agent === id && a.agents[id]?.listed_as === "name_only";
    });
  const groups = [
    {
      key: "park",
      Icon: Archive,
      items: rows("park"),
      label: "worth parking",
      why: "No recorded uses or links from other skills.",
    },
    {
      key: "description",
      Icon: Eye,
      items: descriptions,
      label: descriptions.length === 1 ? "description to check" : "descriptions to check",
      why: nameOnly
        ? agentDisplayName(id) +
          " may see only " +
          (descriptions.length === 1 ? "the name." : "the names.")
        : "An agent may miss part or all of the description.",
    },
    {
      key: "settings",
      Icon: SlidersHorizontal,
      items: rows("settings"),
      label: rows("settings").length === 1 ? "setting to review" : "settings to review",
      why: "Check which agents can choose these skills.",
    },
  ] as const;
  return (
    <section
      aria-label="Unused skills"
      className={mixed ? "border-t border-border-subtle" : undefined}
    >
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-4">
        <div className="min-w-0 flex-1 basis-72">
          <h2>
            <Button
              variant="ghost"
              aria-label={heading}
              onClick={() => open("all")}
              className={cn(
                "h-auto p-0 font-semibold tracking-tight whitespace-normal hover:bg-transparent hover:text-accent",
                mixed ? "text-heading" : "text-display",
              )}
            >
              {heading}
            </Button>
          </h2>
          <p className="mt-1 text-small text-pretty text-text-secondary">{reason}</p>
        </div>
        <div className="flex items-center gap-2">
          {actions > 0 && (
            <Button
              size="sm"
              variant={mixed ? "outline" : "default"}
              onClick={() => open("action")}
            >
              Review{" "}
              {actions === names.length
                ? plural(actions, "skill")
                : formatCount(actions) + " of " + count}
              <ChevronRight />
            </Button>
          )}
          {options}
        </div>
      </div>
      {preview}
      {pending ? (
        <p
          role="status"
          className="border-t border-border-subtle px-4 py-4 text-small text-text-secondary"
        >
          Comparing usage across agents…
        </p>
      ) : (
        (warning || missing > 0) && (
          <div
            role="status"
            className="flex items-center gap-3 border-t border-border-subtle px-4 py-2 text-small break-words text-text-secondary"
          >
            <p className="min-w-0">
              {warning || "Some skills are missing from the comparison."}{" "}
              {actions ? "" : "Suggestions paused."}
            </p>
            <Button size="xs" variant="outline" onClick={requestUsageComparison}>
              Try again
            </Button>
          </div>
        )
      )}
      {actions > 0 && (
        <div className="grid grid-cols-[24px_10rem_minmax(0,1fr)_16px] gap-x-3 border-t border-border-subtle px-2 py-1 @[48rem]:grid-cols-[28px_11rem_minmax(0,1fr)_minmax(0,1.6fr)_16px]">
          {groups.map(
            ({ key, items, label, why, Icon }) =>
              items.length > 0 && (
                <Button
                  key={key}
                  variant="ghost"
                  onClick={() => open(key)}
                  className="col-span-full grid h-auto min-h-12 grid-cols-subgrid items-center justify-items-start gap-x-3 gap-y-0 px-2 py-2 text-left text-body font-normal whitespace-normal"
                >
                  <span className="row-span-2 grid size-6 place-items-center rounded-md bg-bg-tertiary @[48rem]:row-span-1">
                    <Icon />
                  </span>
                  <span className="row-span-2 font-medium @[48rem]:row-span-1">
                    {formatCount(items.length)} {label}
                  </span>
                  <span className="flex max-w-full min-w-0 items-center gap-1.5">
                    <span className="truncate">{items[0]}</span>
                    {items.length > 1 && (
                      <span className="text-small text-text-secondary">
                        +{formatCount(items.length - 1)}
                      </span>
                    )}
                  </span>
                  <span className="col-start-3 row-start-2 text-small text-pretty text-text-secondary @[48rem]:col-auto @[48rem]:row-auto">
                    {why}
                  </span>
                  <ChevronRight className="col-start-4 row-span-2 row-start-1 text-text-tertiary @[48rem]:col-auto @[48rem]:row-auto" />
                </Button>
              ),
          )}
        </div>
      )}
      <div className="flex min-h-10 flex-wrap items-center justify-between gap-1 border-t border-border-subtle px-4 py-1">
        <div className="-ml-2 flex flex-wrap gap-1 text-text-secondary">
          {keep.length > 0 && (
            <Button variant="ghost" size="xs" onClick={() => open("keep")}>
              <Check />
              {linked ? "See links" : formatCount(keep.length) + " to keep"}
              <ChevronRight />
            </Button>
          )}
          {wait.length > 0 && (
            <Button variant="ghost" size="xs" onClick={() => open("wait")}>
              <Clock3 />
              {formatCount(wait.length)}{" "}
              {onlyNew ? "recently added" : recent ? "too new to judge" : "with limited evidence"}
              <ChevronRight />
            </Button>
          )}
        </div>
        {check}
      </div>
    </section>
  );
}

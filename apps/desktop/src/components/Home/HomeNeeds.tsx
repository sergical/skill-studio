// ============================================================================
// HomeNeeds - Home's lead card: what needs the user. Its counts open Skills
// filtered to them, Copy prompt hands all of it to an agent with the Skill
// Studio MCP server (the preview copies line by line), the rows name the
// skills behind the counts, and the footer holds the update check.
// ============================================================================

import { useId, useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  CircleArrowDown,
  Copy,
  Ellipsis,
  Plug,
  Text,
  RefreshCw,
  TriangleAlert,
} from "lucide-react";
import { ATTENTION_ANY_LABEL, ATTENTION_ROW_LABEL, formatCount } from "@skill-studio/lib";
import type { AttentionCategory, SkillSnapshot } from "@skill-studio/lib";
import { Button, cn, Popover, PopoverContent, PopoverTrigger } from "@skill-studio/ui";
import { useDelayedCall } from "../../hooks/useDelayedCall";
import { addToast } from "../../lib/toast";
import type { ReviewGroup } from "../../hooks/useUsageReview";
import { MenuControl, MenuItem } from "../ui/MenuControl";
import { HomeUsage } from "./HomeUsage";
import { TooltipControl } from "../ui/TooltipControl";
import { PROMPT_CLOSING, PROMPT_OPENING, plural, promptFor } from "./home-asks";
import type { HomeCount, HomeNeed, HomeTask } from "./home-asks";
import { HomeTip, HomeTipScope } from "./HomeTip";
import { isClipped } from "./is-clipped";
import type { UpdateCheck } from "./useUpdateCheck";

/** Skills named in the card; the footer counts the rest and opens Skills for them. */
const ROWS = 6;

const COUNT_TONE = { error: "text-error", warning: "text-warning", neutral: "text-text-primary" };

// The Skills table's marks for the same three states, so a state looks the same on both pages.
const STATE_MARK = {
  broken: { Icon: CircleAlert, tone: "text-error" },
  warning: { Icon: TriangleAlert, tone: "text-warning" },
  update: { Icon: CircleArrowDown, tone: "text-text-tertiary" },
} satisfies Record<AttentionCategory, { Icon: typeof CircleAlert; tone: string }>;

/** The ref of the row to return to after its skill's page closes. */
const focusRow = (row: HTMLElement | null) => row?.focus();

/** Copies text and says so in place for 1.5s; a refused clipboard says so in a toast. */
function useCopy() {
  const [copied, setCopied] = useState<string | null>(null);
  const reset = useDelayedCall();
  const copy = (key: string, text: string) => {
    navigator.clipboard.writeText(text).then(
      () => {
        setCopied(key);
        reset.schedule(() => setCopied(null), 1500);
      },
      () => addToast({ type: "error", title: "Couldn't copy to the clipboard" }),
    );
  };
  return { copied, copy };
}

function NeedRow({
  need,
  takeFocus,
  open,
}: {
  need: HomeNeed;
  takeFocus: boolean;
  open: () => void;
}) {
  const name = useRef<HTMLSpanElement>(null);
  const why = useRef<HTMLSpanElement>(null);
  const { Icon, tone } = STATE_MARK[need.category];
  return (
    <li className="col-span-3 grid grid-cols-subgrid">
      <HomeTip
        lines={() => [
          ...(isClipped(name.current) ? [{ text: need.name, oneLine: true }] : []),
          ...(isClipped(why.current) ? [{ text: need.why.text }] : []),
          ...need.why.more,
        ]}
      >
        <Button
          variant="ghost"
          className="col-span-3 grid h-8 grid-cols-subgrid items-center justify-start gap-3 px-2 text-left text-body font-normal transition-none"
          ref={takeFocus ? focusRow : undefined}
          onClick={open}
        >
          <Icon aria-hidden className={cn("size-3.5", tone)} />
          <span ref={name} className="truncate">
            {need.name}
          </span>{" "}
          <span ref={why} className="truncate text-small text-text-secondary">
            {need.why.text}
          </span>
          <span className="sr-only">, {ATTENTION_ROW_LABEL[need.category]}</span>
        </Button>
      </HomeTip>
    </li>
  );
}

interface HomeNeedsProps {
  usage: { snapshot: SkillSnapshot; names: string[]; agents: string[]; active: boolean };
  needs: HomeNeed[];
  tasks: HomeTask[];
  counts: HomeCount[];
  /** A cut list or a history gap can still need attention when no count is available. */
  headline: string | null;
  /** True once a read says no set-up agent has the Skill Studio MCP server. */
  noServer: boolean;
  updateCheck: UpdateCheck;
  /** The skill whose page was just closed, when this list opened it; its row takes focus back. */
  returnTo: string | null;
  openCount: (count: HomeCount, group?: ReviewGroup) => void;
  openSkill: (name: string) => void;
  openNeeds: () => void;
  openSettings: () => void;
}

export function HomeNeeds({
  usage,
  needs,
  tasks,
  counts,
  headline,
  noServer,
  updateCheck,
  returnTo,
  openCount,
  openSkill,
  openNeeds,
  openSettings,
}: HomeNeedsProps) {
  const { copied, copy } = useCopy();
  const [open, setOpen] = useState(false);
  const previewId = useId();
  const prompt = tasks.length ? promptFor(tasks) : "";
  const many = tasks.length > 1;
  const unused = counts.find((c) => c.id === "unused");
  const mixed = unused && counts.length > 1;
  const named = needs.slice(0, mixed ? 3 : ROWS);
  const more = needs.length - named.length;

  // Not "no updates": a check that came back can still have failed to resolve one skill.
  const nothingBroken = "Nothing broken, no warnings";

  // The check sits in the footer; a card with nothing to copy and no rows is one line, and the
  // check ends that line.
  const footer = !unused && (prompt !== "" || named.length > 0);
  const check = (
    <span className="flex min-w-0 items-center gap-1 text-caption text-text-tertiary">
      {updateCheck.checkError ? (
        <Popover>
          <PopoverTrigger render={<Button variant="ghost" size="xs" className="text-warning" />}>
            <TriangleAlert aria-hidden />
            Update check incomplete
          </PopoverTrigger>
          <PopoverContent
            side="top"
            align="end"
            aria-label="Update check incomplete"
            className="w-80 gap-2 bg-bg-elevated text-small text-text-primary ring-border"
          >
            <p className="font-medium">Some updates may be missing</p>
            <div
              role="region"
              aria-label="Error details"
              tabIndex={0}
              className="max-h-40 select-text overflow-y-auto whitespace-pre-line break-words text-text-secondary focus-visible:outline-2 focus-visible:outline-accent"
            >
              {updateCheck.checkError}
            </div>
          </PopoverContent>
        </Popover>
      ) : (
        <span className="min-w-0">{updateCheck.caption}</span>
      )}
      <Button
        variant="ghost"
        size="xs"
        className="-mr-2 text-text-secondary"
        disabled={updateCheck.pending}
        onClick={updateCheck.check}
      >
        <RefreshCw
          aria-hidden
          className={updateCheck.pending ? "motion-safe:animate-spin" : undefined}
        />
        {updateCheck.pending
          ? "Checking…"
          : updateCheck.checkError
            ? "Try again"
            : "Check for updates"}
      </Button>
    </span>
  );

  const preview = prompt && open && (
    <div
      id={previewId}
      className="mx-4 mb-4 flex flex-col gap-1 rounded-md border border-border-subtle bg-bg-primary py-2.5 pr-1.5 pl-3 font-mono text-small leading-relaxed select-text"
    >
      {many && <p>{PROMPT_OPENING}</p>}
      <ul aria-label="Prompt lines" className="flex flex-col gap-1">
        {tasks.map((task) => (
          <li key={task.id} className="flex items-start gap-2">
            <span className={cn("min-w-0 flex-1", many && "pl-[2ch] -indent-[2ch]")}>
              {many ? `- ${task.line}` : promptFor([task])}
            </span>
            {many && (
              <TooltipControl content="Copy this line as a prompt">
                <Button
                  size="icon-xs"
                  variant="ghost"
                  className="text-text-tertiary"
                  aria-label={
                    copied === task.id ? "Copied" : `Copy only this line as a prompt: ${task.line}`
                  }
                  onClick={() => copy(task.id, promptFor([task]))}
                >
                  {copied === task.id ? <Check aria-hidden /> : <Copy aria-hidden />}
                </Button>
              </TooltipControl>
            )}
          </li>
        ))}
      </ul>
      {many && <p>{PROMPT_CLOSING}</p>}
    </div>
  );
  return (
    <section
      aria-label={ATTENTION_ANY_LABEL}
      className="rounded-lg border border-border-subtle bg-bg-secondary"
    >
      {(!unused || mixed) && (
        <>
          <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 px-4 py-3">
            {counts.length > 0 ? (
              // -mx-2 and each count's px-2 put the first number on the card's text edge.
              <div className="-mx-2 flex flex-wrap items-baseline gap-x-2">
                {counts.map(
                  (count) =>
                    count.id !== "unused" && (
                      <Button
                        key={count.id}
                        variant="ghost"
                        className="h-auto items-baseline gap-1.5 px-2 py-0.5 font-normal"
                        onClick={() => openCount(count)}
                      >
                        <span
                          className={cn(
                            "text-display leading-8 font-semibold tabular-nums",
                            COUNT_TONE[count.tone],
                          )}
                        >
                          {formatCount(count.count)}
                        </span>{" "}
                        <span className="text-body text-text-secondary">{count.word}</span>
                      </Button>
                    ),
                )}
              </div>
            ) : (
              <p className="text-heading leading-8 font-semibold">
                {headline ?? "Nothing needs you"}
              </p>
            )}
            {!unused && !footer && check}
            {prompt && (
              <div className="flex flex-wrap items-center gap-2">
                <span className="flex">
                  <Button
                    size="sm"
                    variant={mixed ? "outline" : "default"}
                    className="rounded-r-none"
                    onClick={() => copy("all", prompt)}
                    aria-label={copied === "all" ? "Prompt copied" : "Copy prompt for your agent"}
                  >
                    {copied === "all" ? <Check aria-hidden /> : <Copy aria-hidden />}
                    {/* Both labels share one cell, so the button keeps its width and nothing moves. */}
                    <span className="grid">
                      <span
                        className={cn("col-start-1 row-start-1", copied === "all" && "invisible")}
                      >
                        Copy prompt
                      </span>
                      <span
                        className={cn("col-start-1 row-start-1", copied !== "all" && "invisible")}
                      >
                        Copied
                      </span>
                    </span>
                  </Button>
                  <Button
                    size="icon-sm"
                    variant={mixed ? "outline" : "default"}
                    className="rounded-l-none border-l border-l-black/20"
                    aria-label="Show the prompt"
                    aria-expanded={open}
                    aria-controls={previewId}
                    onClick={() => setOpen((v) => !v)}
                  >
                    <ChevronDown
                      aria-hidden
                      className={cn(
                        "transition-transform duration-150 ease-out motion-reduce:transition-none",
                        open && "rotate-180",
                      )}
                    />
                  </Button>
                </span>
                {noServer && (
                  <TooltipControl content="The prompt needs it, and no agent has it yet.">
                    <Button size="sm" variant="outline" onClick={openSettings}>
                      Connect the MCP server
                    </Button>
                  </TooltipControl>
                )}
              </div>
            )}
          </div>
          {preview}
          {named.length > 0 && (
            // One grid for every row: marks, names and reasons each start on one shared edge. The
            // list's p-2 and a row's px-2 put the marks on the card's text edge.
            <HomeTipScope place="row">
              <ul className="grid grid-cols-[auto_fit-content(45%)_minmax(0,1fr)] gap-x-3 border-t border-border-subtle p-2">
                {named.map((need) => (
                  <NeedRow
                    key={need.name}
                    need={need}
                    takeFocus={returnTo === need.name}
                    open={() => openSkill(need.name)}
                  />
                ))}
              </ul>
            </HomeTipScope>
          )}
          {mixed && more > 0 && (
            <Button
              size="xs"
              variant="ghost"
              className="mb-1 ml-2 text-text-secondary"
              onClick={openNeeds}
            >
              {formatCount(more)} more
              <ChevronRight />
            </Button>
          )}
        </>
      )}
      {unused && (
        <HomeUsage
          {...usage}
          mixed={!!mixed}
          open={(group) => openCount(unused, group)}
          check={check}
          preview={!mixed && preview}
          options={
            !mixed && (
              <AgentOptions
                count={unused.count}
                multipleTasks={many}
                copied={copied === "all"}
                open={open}
                onCopy={() => copy("all", prompt)}
                onToggle={() => setOpen(!open)}
                onConnect={noServer ? openSettings : undefined}
              />
            )
          }
        />
      )}
      {footer && (
        <div className="flex min-h-9 flex-wrap items-center justify-between gap-x-4 border-t border-border-subtle px-4 py-1">
          {more > 0 ? (
            <Button
              variant="ghost"
              size="xs"
              className="-ml-2 text-text-secondary"
              onClick={openNeeds}
            >
              {formatCount(more)} more
              <span className="sr-only">in Skills</span>
              <ChevronRight aria-hidden className="opacity-60" />
            </Button>
          ) : (
            <span className="text-small text-text-secondary">
              {named.length === 0 ? nothingBroken + "." : ""}
            </span>
          )}
          {check}
        </div>
      )}

      <span role="status" className="sr-only">
        {copied ? "Prompt copied" : ""}
      </span>
      <span role="status" className="sr-only">
        {updateCheck.checkError ? "Update check incomplete. Some updates may be missing." : ""}
      </span>
    </section>
  );
}

interface AgentOptionsProps {
  count: number;
  multipleTasks: boolean;
  copied: boolean;
  open: boolean;
  onCopy: () => void;
  onToggle: () => void;
  onConnect?: () => void;
}

function AgentOptions({
  count,
  multipleTasks,
  copied,
  open,
  onCopy,
  onToggle,
  onConnect,
}: AgentOptionsProps) {
  const promptScope = multipleTasks
    ? " for all tasks"
    : count > 1
      ? " for all " + plural(count, "skill")
      : "";
  return (
    <MenuControl
      trigger={copied ? <Check size={16} /> : <Ellipsis size={16} />}
      triggerClassName="grid size-8 place-items-center rounded-md border border-border bg-bg-tertiary hover:bg-bg-hover"
      triggerAriaLabel="Agent options"
      align="end"
    >
      <MenuItem onClick={onCopy}>
        <Copy />
        Copy prompt{promptScope}
      </MenuItem>
      <MenuItem onClick={onToggle}>
        <Text />
        {open ? "Hide prompt" : "Show the prompt" + promptScope}
      </MenuItem>
      {onConnect && (
        <MenuItem onClick={onConnect}>
          <Plug />
          Connect the MCP server
        </MenuItem>
      )}
    </MenuControl>
  );
}

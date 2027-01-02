// ============================================================================
// HomePrompt - "Ask an agent" on Home's lead card: copies what needs the user
// as one prompt for an agent with the Skill Studio MCP server, shows that
// prompt (each line copies on its own), and opens the page that connects the
// server while no agent has it.
// ============================================================================

import { useState } from "react";
import { Check, ChevronDown, Copy, Ellipsis, Plug, Text } from "lucide-react";
import {
  Button,
  buttonVariants,
  cn,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@skill-studio/ui";
import { useDelayedCall } from "../../hooks/useDelayedCall";
import { addToast } from "../../lib/toast";
import { MenuControl, MenuItem } from "../ui/MenuControl";
import { TooltipControl } from "../ui/TooltipControl";
import { PROMPT_CLOSING, PROMPT_OPENING, promptFor } from "./home-asks";
import type { HomeTask } from "./home-asks";

interface HomePromptProps {
  tasks: HomeTask[];
  /** Opens Settings, where the MCP server is connected; set while no agent has the server. */
  connect?: () => void;
  /** An icon alone, for the row that already leads with a button. */
  compact: boolean;
}

export function HomePrompt({ tasks, connect, compact }: HomePromptProps) {
  const [shown, setShown] = useState(false);
  const [copiedLine, setCopiedLine] = useState<string | null>(null);
  const reset = useDelayedCall();
  const many = tasks.length > 1;

  const copy = (text: string, onCopied: () => void) => {
    navigator.clipboard
      .writeText(text)
      .then(onCopied, () => addToast({ type: "error", title: "Couldn't copy to the clipboard" }));
  };
  const copyPrompt = () =>
    copy(promptFor(tasks), () =>
      addToast({
        type: "success",
        title: "Prompt copied",
        message: connect
          ? "Your agent needs the Skill Studio MCP server to follow it."
          : "Paste it to your agent.",
        action: connect && { label: "Connect", onClick: connect },
      }),
    );
  const copyLine = (task: HomeTask) =>
    copy(promptFor([task]), () => {
      setCopiedLine(task.id);
      reset.schedule(() => setCopiedLine(null), 1500);
    });

  return (
    <>
      <MenuControl
        trigger={
          compact ? (
            <Ellipsis size={16} aria-hidden />
          ) : (
            <>
              Ask an agent
              <ChevronDown size={14} aria-hidden />
            </>
          )
        }
        triggerClassName={cn(
          buttonVariants({ variant: "outline", size: compact ? "icon-sm" : "sm" }),
        )}
        triggerAriaLabel={compact ? "Ask an agent" : undefined}
        align="end"
      >
        <MenuItem onClick={copyPrompt}>
          <Copy />
          Copy prompt
        </MenuItem>
        <MenuItem onClick={() => setShown(true)}>
          <Text />
          Show the prompt
        </MenuItem>
        {connect && (
          <MenuItem onClick={connect}>
            <Plug />
            Connect the MCP server
          </MenuItem>
        )}
      </MenuControl>
      <Dialog open={shown} onOpenChange={setShown}>
        <DialogContent className="max-h-[calc(100vh-4rem)] grid-rows-[auto_minmax(0,1fr)_auto] sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>Prompt for your agent</DialogTitle>
            <DialogDescription>
              Paste it to an agent that has the Skill Studio MCP server.
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-1 overflow-y-auto rounded-md border border-border-subtle bg-bg-primary py-2.5 pr-1.5 pl-3 font-mono text-small leading-relaxed break-words select-text">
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
                          copiedLine === task.id
                            ? "Copied"
                            : `Copy only this line as a prompt: ${task.line}`
                        }
                        onClick={() => copyLine(task)}
                      >
                        {copiedLine === task.id ? <Check aria-hidden /> : <Copy aria-hidden />}
                      </Button>
                    </TooltipControl>
                  )}
                </li>
              ))}
            </ul>
            {many && <p>{PROMPT_CLOSING}</p>}
          </div>
          <div className="flex justify-end">
            <Button
              size="sm"
              onClick={() => {
                setShown(false);
                copyPrompt();
              }}
            >
              <Copy aria-hidden />
              Copy prompt
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}

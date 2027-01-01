// ============================================================================
// TurnOffForAgentDialog - confirms "Turn off for <Agent>" from an agent's row.
// It asks the backend first: a skill dotagents manages, or a copy that other
// agents read too, gets the refusal reason and an "Off everywhere" way out
// instead of the confirm. One Activity event holds the undo.
// ============================================================================

import { useState } from "react";
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@skill-studio/ui";
import { homeRelativePath, basename } from "@skill-studio/lib";
import { useSkillTurnOff } from "../../hooks/useSkillTurnOff";
import { useAppStore } from "../../store/appStore";
import { gitWarningText } from "./skill-location-helpers";
import {
  exceptionsText,
  turnedOffToast,
  turnedOnToast,
  turnOffConfirmText,
  turnOffView,
} from "./skill-agent-off-model";
import type { TurnOffAction, TurnOnAction } from "./skill-agent-off-model";

interface TurnOffForAgentDialogProps {
  skillName: string;
  request: TurnOffAction | TurnOnAction;
  onClose: () => void;
  /** `isOff`: the switch goes off. It stays on while the agent's app still loads the skill. */
  onTurnedOff: (isOff: boolean) => void;
  /** Parks the shared copy for every agent: the existing Park action, with its own check and confirm. */
  onOffEverywhere: (request: TurnOffAction) => void;
}

export function TurnOffForAgentDialog({
  skillName,
  request,
  onClose,
  onTurnedOff,
  onOffEverywhere,
}: TurnOffForAgentDialogProps) {
  const addToast = useAppStore((state) => state.addToast);
  const [isRunning, setIsRunning] = useState(false);
  const { agent, agentLabel, target, homeProject } = request;
  const on = request.kind === "turn-on-agent";
  const verb = on ? "Turn on" : "Turn off";
  const { check, turnOff } = useSkillTurnOff(target, agent, on, homeProject);
  const turnOn = useAppStore((state) => state.turnOnForAgent);

  const handleConfirm = () => {
    setIsRunning(true);
    const change = on
      ? turnOn(target, agent, homeProject).then((outcome) => ({
          outcome,
          toast: turnedOnToast(skillName, request, outcome),
        }))
      : turnOff().then((outcome) => ({
          outcome,
          toast: turnedOffToast(skillName, request, outcome),
        }));
    change
      .then(({ outcome, toast }) => {
        addToast(
          homeProject ? { ...toast, title: `${toast.title} in ${basename(homeProject)}` } : toast,
        );
        onTurnedOff(!outcome.exceptions?.some((by) => by.app));
      })
      .catch((err) => {
        addToast({
          type: "error",
          title: `Couldn't turn ${on ? "on" : "off"} for ${agentLabel}`,
          message: err instanceof Error ? err.message : String(err),
        });
      })
      .finally(() => setIsRunning(false));
  };

  const view = check ? turnOffView(check) : null;
  const way = check?.way ?? "setting";
  const except = exceptionsText(agentLabel, check?.exceptions);
  const gitWarning = check?.settings_file
    ? check.project &&
      check.git_tracked !== false &&
      `${check.git_tracked ? "Git tracks this file." : "Could not check whether Git tracks this file."} Sharing the change affects everyone using ${agentLabel} in this repo.`
    : check?.project && gitWarningText(check.git_tracked, "parking");

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>
            {verb} {skillName} for {agentLabel}
            {homeProject && ` in ${basename(homeProject)}`}?
          </DialogTitle>
          <DialogDescription>
            {view === null
              ? "Checking…"
              : view.kind === "refused"
                ? view.reason
                : check?.settings_file && check.project
                  ? `${verb} in this repo only. The skill stays in place. Skill Studio edits ${homeRelativePath(homeProject ? check.settings_file : check.settings_file.replace(check.project + "/", ""))}.`
                  : on
                    ? "Other agents keep their settings."
                    : turnOffConfirmText(skillName, request, way)}
            {view?.kind === "confirm" && except && (
              <span className="mt-2 block text-small text-text-secondary">{except}</span>
            )}
            {view?.kind === "confirm" && gitWarning && (
              <span className="mt-2 block text-small text-text-secondary">{gitWarning}</span>
            )}
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button variant="outline" onClick={onClose} disabled={isRunning}>
            Cancel
          </Button>
          {view?.kind === "refused" ? (
            !on &&
            view.offEverywhere && (
              <Button onClick={() => onOffEverywhere(request)}>Off everywhere</Button>
            )
          ) : (
            <Button onClick={handleConfirm} busy={isRunning} disabled={view === null}>
              {verb} for {agentLabel}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

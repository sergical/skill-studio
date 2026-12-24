// ============================================================================
// SkillPage - Full-page view of an installed skill: header (name, one
// primary action, overflow menu, chips, source ledger),
// the "where it lives" locations card and the SKILL.md card.
// ============================================================================

import { useCallback, useEffect, useRef, useState } from "react";
import { lifecycleTargetForDeployment } from "../../lib/skill-lifecycle-target";
import { editableDeployments, parseYamlFrontmatterError } from "@skill-studio/lib";
import type {
  Deployment,
  FrontmatterQuoteRepair,
  FrontmatterRepairKind,
  InstalledSkill,
  SkillHistory,
  UpstreamAhead,
} from "@skill-studio/lib";
import type { ActiveView } from "../../store/appStore";
import { useAppStore } from "../../store/appStore";
import { PageShell } from "../Shell/PageShell";
import { DiscardChangesDialog } from "./DiscardChangesDialog";
import { InstalledSkillHeader } from "./InstalledSkillHeader";
import { backLabel } from "./skill-page-nav";
import { SkillCompareDialog } from "./SkillCompareDialog";
import { SkillFrontmatterRepairDialog } from "./SkillFrontmatterRepairDialog";
import { SkillLocationsCard } from "./SkillLocationsCard";
import { SkillMarkdownCard } from "./SkillMarkdownCard";
import { SkillPageHeaderActions } from "./SkillPageHeaderActions";
import { SkillVisibility } from "./SkillVisibility";
import { SkillPropertiesRail } from "./SkillPropertiesRail";
import { SkillRepairCard } from "./SkillRepairCard";
import { saveSkillEditorDraft } from "./skill-editor-save";
import { useSkillPageActions } from "./skill-page-actions";
import { repinDeployment, resolveSkillPageDeployment } from "./skill-page-deployment";
import { useSkillCompareDialog } from "./useSkillCompareDialog";
import { useSkillEscapeGuard } from "./useSkillEscapeGuard";
import { useSkillFrontmatterRepair } from "./useSkillFrontmatterRepair";
import { useSkillMdEditorState } from "./useSkillMdEditorState";

interface SkillPageProps {
  /** `null` when the skill named by the route was removed since the page opened. */
  skill: InstalledSkill | null;
  /** The snapshot's forks whose original repo is ahead. */
  upstreamAhead?: UpstreamAhead[];
  /** The snapshot's 30-day use history, for each agent's uses on the Agents section. */
  history?: SkillHistory;
  /** The specific deployment the caller clicked, when known - see `ActiveView`'s "skill" kind. */
  deploymentPath?: string;
  onBack: () => void;
  onRemoveComplete: () => void;
  /** The view the page was opened from, for the back button's label. */
  from: ActiveView;
}

interface UseSkillMdContentParams {
  skill: InstalledSkill | null;
  skillMdPath: string | undefined;
  deployment: Deployment | undefined;
  addToast: ReturnType<typeof useAppStore.getState>["addToast"];
}

/** Loads the selected copy and keeps Save tied to the bytes the editor opened. */
function useSkillMdContent({ skill, skillMdPath, deployment, addToast }: UseSkillMdContentParams) {
  const forkSkill = useAppStore((state) => state.forkSkill);
  const readInstalledSkillMd = useAppStore((state) => state.readInstalledSkillMd);
  const writeInstalledSkillMdIfUnchanged = useAppStore(
    (state) => state.writeInstalledSkillMdIfUnchanged,
  );
  const [rawContent, setRawContent] = useState<string | null>(null);
  const [isLoadingContent, setIsLoadingContent] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [isSaving, setIsSaving] = useState(false);

  // Two reads of the same path can overlap when an editor saves several times.
  const currentFile = useRef<{ path: string; hash?: string } | null>(null);
  const latestRead = useRef(0);

  /** Reads SKILL.md at `path`; `showSkeleton` swaps the card for the loading skeleton (initial load and retry), a silent reload keeps the current content up until the read lands. */
  const loadContent = useCallback(
    (path: string, showSkeleton: boolean) => {
      if (currentFile.current?.path !== path) return;
      const read = ++latestRead.current;
      setLoadError(null);
      if (showSkeleton) setIsLoadingContent(true);
      const isCurrent = () => currentFile.current?.path === path && latestRead.current === read;
      readInstalledSkillMd(path)
        .then((content) => {
          if (isCurrent()) setRawContent(content);
        })
        .catch((err) => {
          if (isCurrent()) setLoadError(err instanceof Error ? err.message : "Unknown error");
        })
        .finally(() => {
          if (isCurrent()) setIsLoadingContent(false);
        });
    },
    [readInstalledSkillMd],
  );

  /** Keep the card in place during an external edit or a switch between copies. */
  const lastLoadedSkillRef = useRef<string | undefined>(undefined);

  useEffect(() => {
    // Only refresh the preview. The editor keeps the original bytes it opened
    // so Save can still detect a concurrent edit to this copy.
    const isCopySwitch = skill?.name !== undefined && lastLoadedSkillRef.current === skill.name;
    lastLoadedSkillRef.current = skillMdPath ? skill?.name : undefined;
    currentFile.current = skillMdPath
      ? { path: skillMdPath, hash: deployment?.content_hash }
      : null;
    // react-doctor-disable-next-line react-hooks-js/set-state-in-effect -- syncs an async load: skillMdPath changing kicks off loadContent below, an external Tauri read
    if (!isCopySwitch) setRawContent(null);
    if (skillMdPath) {
      // A changed hash can supersede the first read. Keep its skeleton until
      // the latest read finishes, or the existing preview if it already loaded.
      loadContent(skillMdPath, !isCopySwitch);
    } else {
      // react-doctor-disable-next-line react-hooks-js/set-state-in-effect -- there is no longer a file to load
      setIsLoadingContent(false);
      // react-doctor-disable-next-line react-hooks-js/set-state-in-effect -- discard the previous file's error
      setLoadError(null);
    }
  }, [skill?.name, skillMdPath, deployment?.content_hash, loadContent]);

  // A dotagents/skills.sh-managed skill would have its edits overwritten by
  // the next sync/update - saving forks it first so the edit sticks.
  const needsForkToSave = skill?.source_kind === "dotagents" || skill?.source_kind === "skills-sh";

  // A Promise chain, not a try/finally statement, so the compiler can still
  // optimize this component (it doesn't support `finally` clauses yet).
  const handleSave = (content: string, openedContent: string, onSaved: () => void) => {
    // Ignore a duplicate save request (e.g. Cmd+S fired while the Save
    // button's own click is already in flight).
    if (!skill || !skillMdPath || isSaving) return;
    setIsSaving(true);

    // A fork failure already shows its own toast and must skip the write -
    // this flag lets the generic catch below tell that case apart from a
    // write failure without a second, redundant toast.
    let forkFailed = false;
    // `skillMdPath` is only set once `deployment` resolves (see above), so
    // it's non-null here.
    const forkIfNeeded = needsForkToSave
      ? forkSkill(lifecycleTargetForDeployment(deployment!)).catch((err) => {
          forkFailed = true;
          addToast({
            type: "error",
            title: "Couldn't fork before saving",
            message: err instanceof Error ? err.message : "Unknown error",
          });
        })
      : Promise.resolve();

    return forkIfNeeded
      .then(() => {
        if (forkFailed) return;
        return saveSkillEditorDraft(
          { path: skillMdPath, openedContent, draftContent: content },
          writeInstalledSkillMdIfUnchanged,
        ).then((savedDraft) => {
          if (currentFile.current?.path !== skillMdPath) return;
          // A read racing the write can return the old text even on this
          // same path. If the folder changed during Save, read after commit
          // to pick up any newer edit. Otherwise we already have the bytes.
          if (currentFile.current.hash !== deployment?.content_hash) {
            loadContent(skillMdPath, false);
          } else {
            latestRead.current += 1;
            setIsLoadingContent(false);
            setLoadError(null);
            setRawContent(savedDraft.openedContent);
          }
          onSaved();
        });
      })
      .catch((err) => {
        const message = err instanceof Error ? err.message : String(err);
        const isConflict = message.includes("SKILL.md changed on disk since it was loaded");
        if (isConflict) loadContent(skillMdPath, false);
        addToast({
          type: "error",
          title: isConflict ? "SKILL.md changed on disk" : "Couldn't save SKILL.md",
          message: isConflict
            ? "Your draft is still open. Cancel editing to view the latest file; you will be asked before the draft is discarded."
            : message,
        });
      })
      .finally(() => {
        setIsSaving(false);
      });
  };

  const handleRetryLoad = () => {
    if (skillMdPath) loadContent(skillMdPath, true);
  };

  return {
    rawContent,
    isLoadingContent,
    loadError,
    isSaving,
    needsForkToSave,
    loadContent,
    handleSave,
    handleRetryLoad,
  };
}

/**
 * Full-page view of an installed skill: `InstalledSkillHeader` (which owns
 * the back button, name, primary action, overflow menu,
 * chips, and source ledger), then a single-column body - `SkillLocationsCard`
 * and `SkillMarkdownCard`.
 */
export function SkillPage({
  skill,
  upstreamAhead,
  history,
  deploymentPath,
  onBack,
  onRemoveComplete,
  from,
}: SkillPageProps) {
  const addToast = useAppStore((state) => state.addToast);
  const writeInstalledSkillMdIfUnchanged = useAppStore(
    (state) => state.writeInstalledSkillMdIfUnchanged,
  );
  const openSkill = useAppStore((state) => state.openSkill);
  const activeView = useAppStore((state) => state.activeView);
  const clearSkillIntent = useAppStore((state) => state.clearSkillIntent);
  const pageActions = useSkillPageActions(skill, onRemoveComplete);
  const [openRepairKind, setOpenRepairKind] = useState<FrontmatterRepairKind | null>(null);

  const { isCompareOpen, setIsCompareOpen } = useSkillCompareDialog(skill?.name);

  // Opening with `intent: "compare"` shows the dialog exactly once - the
  // intent is cleared as soon as it opens, so navigating away and back to
  // this page (without a fresh compare request) never reopens it.
  useEffect(() => {
    if (activeView.kind === "skill" && activeView.intent === "compare") {
      // react-doctor-disable-next-line react-hooks-js/set-state-in-effect -- syncs from an external source (the app's navigation intent), not a value derivable at render
      setIsCompareOpen(true);
      clearSkillIntent();
    }
  }, [activeView, clearSkillIntent, setIsCompareOpen]);

  const pinned = useAppStore((state) => state.pinnedDeployment);
  const setPinnedDeployment = useAppStore((state) => state.setPinnedDeployment);
  const currentPinned = repinDeployment(pinned, skill, deploymentPath);
  useEffect(() => {
    if (currentPinned !== pinned) setPinnedDeployment(currentPinned);
  }, [currentPinned, pinned, setPinnedDeployment]);

  const { deployment, deploymentUnresolved, isDeploymentBroken, skillMdPath, isPluginManaged } =
    resolveSkillPageDeployment(skill, deploymentPath ?? currentPinned.path);

  const { frontmatterRepairs, isFrontmatterPreviewSettled, clearFrontmatterRepair } =
    useSkillFrontmatterRepair(deployment);
  const openRepair = frontmatterRepairs.find((repair) => repair.kind === openRepairKind);

  const {
    rawContent,
    isLoadingContent,
    loadError,
    isSaving,
    needsForkToSave,
    loadContent,
    handleSave: saveContent,
    handleRetryLoad,
  } = useSkillMdContent({ skill, skillMdPath, deployment, addToast });

  const {
    editorOpenedContent,
    setEditorOpenedContent,
    isEditing,
    isEditorDirty,
    setIsEditorDirty,
    editorHighlightLine,
    setEditorHighlightLine,
  } = useSkillMdEditorState(skill?.name, skillMdPath);

  const { pendingDiscard, setPendingDiscard } = useSkillEscapeGuard(
    isEditing,
    isEditorDirty,
    onBack,
  );

  const handleSave = (content: string) => {
    if (editorOpenedContent === null) return;
    void saveContent(content, editorOpenedContent, () => {
      setEditorOpenedContent(null);
      setIsEditorDirty(false);
    });
  };

  const handleQuoteRepair = (repair: FrontmatterQuoteRepair) => {
    if (!skillMdPath || rawContent === null) return;
    writeInstalledSkillMdIfUnchanged(skillMdPath, rawContent, repair.fixedContent)
      .then(() => {
        addToast({ type: "success", title: `Quoted the ${repair.key}` });
        loadContent(skillMdPath, false);
      })
      .catch((err) => {
        addToast({
          type: "error",
          title: "Couldn't quote the value",
          message: err instanceof Error ? err.message : String(err),
        });
      });
  };

  const openEditor = (line?: number) => {
    if (rawContent === null) return;
    setEditorOpenedContent(rawContent);
    setEditorHighlightLine(line);
    setIsEditorDirty(false);
  };
  const yamlViolation = deployment?.spec_violations?.find((violation) =>
    violation.startsWith("invalid YAML frontmatter at line "),
  );
  const startEditing = () =>
    openEditor(yamlViolation ? parseYamlFrontmatterError(yamlViolation)?.line : undefined);

  if (!skill) {
    const name = activeView.kind === "skill" ? activeView.name : "";
    return (
      <PageShell title={name} parent={{ label: backLabel(from), onClick: onBack }}>
        <p className="text-body text-text-tertiary">This skill is no longer installed.</p>
      </PageShell>
    );
  }

  const visibility = deployment && !isDeploymentBroken && (
    <SkillVisibility
      key={deployment.path}
      skill={skill}
      deployment={deployment}
      history={history}
      initialClient={from.kind === "listing" ? from.harness : undefined}
      listingScope={from.kind === "listing" ? from.scope : undefined}
    />
  );

  return (
    <PageShell
      title={skill.name}
      parent={{ label: backLabel(from), onClick: onBack }}
      actions={<SkillPageHeaderActions actions={pageActions} />}
    >
      <div className="@container">
        <div className="grid grid-cols-1 gap-8 @[48rem]:grid-cols-[minmax(0,1fr)_260px]">
          <div className="flex min-w-0 flex-col gap-8">
            <InstalledSkillHeader
              skill={skill}
              upstreamAhead={upstreamAhead}
              deployment={deployment ?? undefined}
              frontmatterRepairs={frontmatterRepairs}
              isFrontmatterPreviewSettled={isFrontmatterPreviewSettled}
              skillMdContent={rawContent}
              onQuoteRepair={isPluginManaged ? undefined : handleQuoteRepair}
              onFixRepair={setOpenRepairKind}
              onEditManually={isPluginManaged ? undefined : openEditor}
            />

            {visibility}
            <SkillLocationsCard skill={skill} onCompareCopies={() => setIsCompareOpen(true)} />

            {deployment && isDeploymentBroken ? (
              <SkillRepairCard skill={skill} deployment={deployment} />
            ) : (
              <SkillMarkdownCard
                deploymentUnresolved={deploymentUnresolved}
                ownDeploymentOptions={editableDeployments(skill)}
                deployment={deployment ?? undefined}
                onSelectDeployment={(path) => openSkill(skill.name, path)}
                rawContent={rawContent}
                isLoadingContent={isLoadingContent}
                loadError={loadError}
                onRetry={handleRetryLoad}
                editState={
                  editorOpenedContent !== null
                    ? {
                        kind: "editing",
                        openedContent: editorOpenedContent,
                        isDirty: isEditorDirty,
                        isSaving,
                      }
                    : { kind: "viewing" }
                }
                onStartEdit={startEditing}
                saveLabel={needsForkToSave ? "Fork and save" : "Save"}
                onSave={handleSave}
                onCancelEdit={() => {
                  setEditorOpenedContent(null);
                  setIsEditorDirty(false);
                }}
                onDirtyChange={setIsEditorDirty}
                highlightLine={editorHighlightLine}
              />
            )}
          </div>

          <SkillPropertiesRail skill={skill} selectedPlugin={deployment?.plugin} />
        </div>
      </div>

      {isCompareOpen && (
        <SkillCompareDialog skill={skill} onClose={() => setIsCompareOpen(false)} />
      )}

      {openRepair && deployment && (
        <SkillFrontmatterRepairDialog
          key={openRepair.proposal_id}
          target={lifecycleTargetForDeployment(deployment)}
          preview={openRepair}
          onClose={() => setOpenRepairKind(null)}
          onEditManually={startEditing}
          onApplied={() => {
            clearFrontmatterRepair();
            if (skillMdPath) loadContent(skillMdPath, false);
          }}
        />
      )}

      {pageActions.updateDialog}

      <DiscardChangesDialog
        open={pendingDiscard !== null}
        onOpenChange={(open) => {
          if (!open) setPendingDiscard(null);
        }}
        onDiscard={() => {
          // The step may land on this same SKILL.md, which would not reset the editor by itself.
          setEditorOpenedContent(null);
          setIsEditorDirty(false);
          pendingDiscard?.();
          setPendingDiscard(null);
        }}
      />
    </PageShell>
  );
}

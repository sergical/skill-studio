import { useEffect } from "react";
import { homeRelativePath, joinNames } from "@skill-studio/lib";
import { keptEditorSaves, openKeptEditorSaves } from "../lib/skill-api";
import { invokeErrorMessage } from "../lib/skill-command-error";
import { useAppStore } from "../store/appStore";

/** `find-bugs/SKILL.md`: the file with the folder that says which skill it is in. */
const shortName = (path: string) => path.split("/").slice(-2).join("/");

/** A save a program made through a file Skill Studio had moved aside is not in the live
 * file. Names those files once per start, and on every start until they are moved. */
export function useKeptEditorSavesNotice() {
  const addToast = useAppStore((state) => state.addToast);
  useEffect(() => {
    let mounted = true;
    const openFiles = () =>
      openKeptEditorSaves().catch((err) =>
        addToast({
          type: "error",
          title: "Couldn't open the files",
          message: invokeErrorMessage(err),
        }),
      );
    keptEditorSaves()
      .then((files) => {
        if (!mounted || files.length === 0) return;
        const one = files.length === 1;
        const names = joinNames([...new Set(files.map((file) => shortName(file.original)))]);
        addToast({
          type: "warning",
          title: one ? "A save was kept aside" : `${files.length} saves were kept aside`,
          message: `The last save of ${names} is in a separate file. Copy what you need, then delete that file.`,
          details: files
            .map(
              (file) =>
                `The save is in ${homeRelativePath(file.kept)}. The skill uses ${homeRelativePath(file.original)}.`,
            )
            .join("\n\n"),
          duration: Infinity,
          action: { label: "Open both", onClick: () => void openFiles(), keepsToast: true },
        });
      })
      .catch(() => undefined);
    return () => {
      mounted = false;
    };
  }, [addToast]);
}

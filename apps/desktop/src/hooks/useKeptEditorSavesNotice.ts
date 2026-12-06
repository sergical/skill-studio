import { useEffect } from "react";
import { homeRelativePath } from "@skill-studio/lib";
import { keptEditorSaves } from "../lib/skill-api";
import { useAppStore } from "../store/appStore";

/** A save a program made through a file Skill Studio had moved aside is not in the live
 * file. Names those files once per start, and on every start until they are moved. */
export function useKeptEditorSavesNotice() {
  const addToast = useAppStore((state) => state.addToast);
  useEffect(() => {
    let mounted = true;
    keptEditorSaves()
      .then((files) => {
        if (!mounted || files.length === 0) return;
        addToast({
          type: "warning",
          title:
            files.length === 1 ? "A save was kept aside" : `${files.length} saves were kept aside`,
          message: `A program saved into a file Skill Studio had moved aside during a change, so the save is not in the live file. Copy what you need from ${files
            .map((file) => `${homeRelativePath(file.kept)} into ${homeRelativePath(file.original)}`)
            .join(
              ", and from ",
            )}, then delete ${files.length === 1 ? "the kept file" : "the kept files"}.`,
          duration: Infinity,
        });
      })
      .catch(() => undefined);
    return () => {
      mounted = false;
    };
  }, [addToast]);
}

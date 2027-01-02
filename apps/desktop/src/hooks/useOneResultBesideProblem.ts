import { useEffect } from "react";
import { toast } from "sonner";
import type { ToastT } from "sonner";

/** Closes `older`, the results between the newest notice and a warning or a failure behind it, so
 * the two fit in the sidebar. Work in progress stays: it closes itself with its outcome. */
export function useOneResultBesideProblem(older: readonly ToastT[]) {
  const ids = JSON.stringify(older.flatMap(({ id, type }) => (type === "loading" ? [] : [id])));
  useEffect(() => {
    // SAFETY: `ids` is the list of toast ids written two lines up.
    for (const id of JSON.parse(ids) as ToastT["id"][]) toast.dismiss(id);
  }, [ids]);
}

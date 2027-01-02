import { ask as askNative } from "@tauri-apps/plugin-dialog";
import { startUserAction } from "./webview-telemetry";

/** Asks the user to confirm in a native dialog. The window gets no event for the answer, so the
 * work that follows is counted from here. */
export async function ask(...question: Parameters<typeof askNative>): Promise<boolean> {
  const confirmed = await askNative(...question);
  startUserAction();
  return confirmed;
}

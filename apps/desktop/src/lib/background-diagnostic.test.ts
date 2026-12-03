// @vitest-environment happy-dom
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, it } from "vitest";
import { reportBackgroundFailure, retryBackgroundFailures } from "./skill-api";

afterEach(() => {
  clearMocks();
  localStorage.clear();
});

it("delivers an undelivered listener diagnostic once after the desktop reconnects", async () => {
  mockIPC(() => {
    throw new Error("bridge unavailable");
  });
  await reportBackgroundFailure("listen_for_status", new Error("status listener refused"));
  const saved: unknown[] = [];
  mockIPC((command, args) => {
    if (command !== "record_webview_background_failure") throw new Error(command);
    saved.push(args);
  });
  await retryBackgroundFailures();
  await retryBackgroundFailures();
  expect(saved).toEqual([{ task: "listen_for_status", message: "status listener refused" }]);
});

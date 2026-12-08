// @vitest-environment happy-dom
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { Toaster } from "sonner";
import { afterEach, expect, it } from "vitest";
import { TelemetryCard } from "./TelemetryCard";

afterEach(async () => {
  cleanup();
  await Promise.resolve();
  clearMocks();
});

it("keeps the draft and shows the backend reason when feedback fails, then retries", async () => {
  let sends = 0;
  mockIPC(
    (command) => {
      if (command === "get_telemetry_enabled") return true;
      if (command === "feedback_available") return true;
      if (command === "get_webview_telemetry") return false;
      if (command === "send_feedback") {
        sends += 1;
        if (sends === 1) {
          throw new Error("Feedback could not be delivered. Try again.");
        }
        return "feedback-ok";
      }
      return null;
    },
    { shouldMockEvents: true },
  );

  const user = userEvent.setup();
  render(
    <>
      <TelemetryCard />
      <Toaster />
    </>,
  );

  await user.click(await screen.findByRole("button", { name: "Send feedback" }));
  await user.type(screen.getByLabelText("What you were doing"), "Scanning my skills");
  await user.click(screen.getByRole("combobox", { name: "Kind" }));
  await user.click(await screen.findByRole("option", { name: "Broken" }));
  await user.click(screen.getByRole("combobox", { name: "Impact" }));
  await user.click(await screen.findByRole("option", { name: "Blocked" }));
  await user.type(
    screen.getByLabelText("What happened"),
    "Scan returned nothing and I expected the skill list.",
  );

  const form = screen.getByRole("button", { name: "Send feedback" }).closest("form");
  expect(form).toBeTruthy();
  await user.click(within(form!).getByRole("button", { name: "Send feedback" }));

  expect(await screen.findByText("Couldn't send feedback")).toBeTruthy();
  expect(screen.getByText("Feedback could not be delivered. Try again.")).toBeTruthy();
  expect(screen.getByLabelText("What you were doing")).toHaveProperty(
    "value",
    "Scanning my skills",
  );
  expect(screen.getByLabelText("What happened")).toHaveProperty(
    "value",
    "Scan returned nothing and I expected the skill list.",
  );

  await user.click(within(form!).getByRole("button", { name: "Send feedback" }));
  await waitFor(() => expect(screen.getByText("Feedback sent")).toBeTruthy());
  expect(sends).toBe(2);
  expect(screen.queryByLabelText("What you were doing")).toBeNull();
});

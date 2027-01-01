// ============================================================================
// Skill Studio - Toast notifications
// Thin wrapper over sonner, keeping the `addToast({ type, title, message,
// duration, action })` call-site shape every caller already uses.
// ============================================================================

import { createElement } from "react";

import { toast } from "sonner";

import { ToastMessage } from "../components/ui/ToastMessage";

import type { Toast } from "@skill-studio/lib";

/** Long enough to read a message and reach its button. Sonner pauses the time while the pointer
 * is on the toast. */
const SHORT_MS = 4000;
const WITH_ACTION_MS = 6000;
const PROBLEM_MS = 8000;

function defaultDuration({ type, action }: Omit<Toast, "id">): number {
  if (type === "error" || type === "warning") return PROBLEM_MS;
  return action ? WITH_ACTION_MS : SHORT_MS;
}

/** Sonner's own id type is `string | number`; ours is always a string. */
const newToastId = () => `toast_${Date.now()}_${Math.random().toString(36).substr(2, 9)}`;

export function addToast(input: Omit<Toast, "id">): string {
  return showToast(newToastId(), input);
}

/** Says that work runs behind the page, on screen and to a screen reader. Call the result with
 * the outcome, which takes the place of `title`. */
export function addProgressToast(title: string): (outcome: Omit<Toast, "id">) => void {
  const id = newToastId();
  toast.loading(title, { id });
  return (outcome) => void showToast(id, outcome);
}

function showToast(id: string, input: Omit<Toast, "id">): string {
  const { type, title, message, action, cancel } = input;
  const duration = input.duration ?? defaultDuration(input);

  toast[type](title, {
    id,
    description: message ? createElement(ToastMessage, { text: message }) : undefined,
    duration,
    // A toast that stays needs a way to go away.
    closeButton: duration === Infinity && !action,
    action: action ? { label: action.label, onClick: action.onClick } : undefined,
    cancel: cancel ? { label: cancel.label, onClick: cancel.onClick } : undefined,
  });

  return id;
}

export function dismissToast(id: string): void {
  toast.dismiss(id);
}

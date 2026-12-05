import { z } from "zod";
import type { UpdateAllItem } from "@skill-studio/lib";

const commandFailure = z.object({
  code: z.string(),
  message: z.string(),
  force_restorable: z.boolean().optional(),
});

export class SkillCommandError extends Error {
  constructor(
    message: string,
    readonly code: string,
    readonly forceRestorable?: boolean,
  ) {
    super(message);
  }
}

export function normalizeCommandError(cause: unknown): Error {
  if (cause instanceof Error) return cause;
  const message = String(cause);
  if (message.startsWith("{")) {
    try {
      const parsed = commandFailure.safeParse(JSON.parse(message));
      if (parsed.success)
        return new SkillCommandError(
          parsed.data.message,
          parsed.data.code,
          parsed.data.force_restorable,
        );
    } catch {
      return new Error(message);
    }
  }
  return new Error(message);
}

const PRIMITIVE_REJECTION = z.union([z.string(), z.number(), z.boolean(), z.bigint()]);

/** The text to show for a caught rejection. A command rejection is already an `Error` (see
 * `normalizeCommandError`), so this reads its message. */
export function invokeErrorMessage(cause: unknown): string {
  if (cause instanceof Error) return cause.message;
  // Other callers (a clipboard rejection, say) can pass anything: a primitive reads as itself,
  // and any other value as "Unknown error", not "[object Object]".
  const primitive = PRIMITIVE_REJECTION.safeParse(cause);
  return primitive.success ? String(primitive.data) : "Unknown error";
}

/** Older batch responses only carry the last message for each skill name. */
export function updateFailureText(
  item: Pick<UpdateAllItem, "skill" | "error" | "target_path">,
  messages: Record<string, string>,
): string {
  const problem = item.error;
  const path = problem?.path;
  const message =
    path && problem.message.startsWith(`${path} `)
      ? problem.message.slice(path.length).trimStart()
      : problem?.message;
  const reason = problem
    ? [message, problem.detail].filter(Boolean).join(": ")
    : (messages[item.skill] ?? `${item.skill} failed`);
  const short = reason.length > 140 ? `${reason.slice(0, 139)}…` : reason;
  const cause = problem?.path;
  return [item.target_path, cause === item.target_path ? null : cause, short]
    .filter(Boolean)
    .join(": ");
}

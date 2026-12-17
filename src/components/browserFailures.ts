import messages from "../../crates/solar-tools/src/browser/errors.json" with { type: "json" };

// Render only local copy for known codes, even when a paired host supplies the error.
export function browserFailureMessage(error: unknown): string | undefined {
  const text = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  const code = /^Browser \[([a-z_]+)\]/.exec(text)?.[1];
  if (code && Object.hasOwn(messages, code)) return messages[code as keyof typeof messages];
  if (text.includes("Protected browser operation failed or was blocked")) return messages.browser_failed;
  return undefined;
}

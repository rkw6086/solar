// Keep the existing storage key so the upgrade is a single atomic write,
// including when the browser is near its storage quota.
export const previewKey = "solar.preview.v1";
export const previewSchemaVersion = 3;

type Row = Record<string, unknown>;
const object = (value: unknown): value is Row =>
  value !== null && typeof value === "object" && !Array.isArray(value);

function rename(row: Row, oldKey: string, newKey: string) {
  if (!Object.hasOwn(row, oldKey)) return;
  if (!Object.hasOwn(row, newKey)) row[newKey] = row[oldKey];
  delete row[oldKey];
}

function migrateIds(value: unknown) {
  if (!object(value)) return;
  rename(value, "spriteId", "orbitId");
  rename(value, "spriteIds", "orbitIds");
  rename(value, "leadSpriteId", "leadOrbitId");
  rename(value, "allSprites", "allOrbits");
}

function migrateArguments(tool: unknown, args: unknown) {
  if (!object(args)) return;
  if (tool === "memory_save") {
    migrateIds(args);
    if (args.scope === "sprite") args.scope = "orbit";
  } else if (tool === "orbit_delegate" || tool === "routine_create" || tool === "routine_update") {
    migrateIds(args);
  }
}

function migrateReceipt(tool: unknown, output: string): string {
  if (!["memory_save", "memory_search", "routine_create", "routine_update", "routine_list", "routine_run"].includes(String(tool))) return output;
  try {
    const value: unknown = JSON.parse(output);
    if (Array.isArray(value)) value.forEach(migrateIds);
    else if (object(value)) {
      migrateIds(value);
      migrateIds(value.routine);
      if (Array.isArray(value.routines)) value.routines.forEach(migrateIds);
    }
    return JSON.stringify(value);
  } catch {
    return output; // Plain text errors and truncated receipts remain readable.
  }
}

function migrateMessage(message: Row) {
  if (message.role !== "tool") return;
  const activity = message.toolActivity;
  if (object(activity)) {
    migrateArguments(activity.name, activity.arguments);
    if (typeof activity.output === "string") activity.output = migrateReceipt(activity.name, activity.output);
  } else if (typeof message.content === "string") {
    const newline = message.content.indexOf("\n");
    if (newline < 0) return;
    const tool = message.content.slice(0, newline);
    message.content = tool + "\n" + migrateReceipt(tool, message.content.slice(newline + 1));
  }
}

export function readPreviewStorage(storage: Pick<Storage, "getItem" | "setItem">): Row | undefined {
  const raw = storage.getItem(previewKey);
  if (!raw) return undefined;
  const state: unknown = JSON.parse(raw);
  if (!object(state)) return undefined;
  if (typeof state.schemaVersion === "number" && state.schemaVersion >= previewSchemaVersion) return state;
  rename(state, "sharingSpriteIds", "sharingOrbitIds");
  if (Array.isArray(state.skills)) {
    for (const row of state.skills) {
      if (!object(row)) continue;
      migrateIds(row);
      if (row.scope === "sprite") row.scope = "orbit";
    }
  }
  for (const key of ["conversations", "sharedFolders", "messages", "memories", "routines", "tasks", "approvals", "attentionItems"]) {
    const rows = state[key];
    if (!Array.isArray(rows)) continue;
    for (const row of rows) {
      if (!object(row)) continue;
      migrateIds(row);
      if (key === "messages") migrateMessage(row);
      if (key === "approvals") migrateArguments(row.tool, row.arguments);
    }
  }
  state.schemaVersion = previewSchemaVersion;
  try {
    storage.setItem(previewKey, JSON.stringify(state));
  } catch {
    // The current session can use the upgraded data. A later launch retries
    // persistence if the browser temporarily disallows writes.
  }
  return state;
}

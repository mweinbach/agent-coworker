/**
 * Tool-card copy primitives shared by the desktop and mobile chat feeds.
 *
 * Each app keeps its own `formatToolCard` (titles, subtitle composition,
 * detail rows and app-specific tool branches differ), but the value
 * extraction helpers, native Google tool summaries, ask-answer summaries and
 * the generic state/result wording are identical and live here.
 */
import { ASK_SKIP_TOKEN } from "./ask";
import type { ToolFeedState } from "./toolFeedState";

type ToolCardDetailsRow = {
  label: string;
  value: string;
};

export type ToolCardFormatting = {
  details: ToolCardDetailsRow[];
  subtitle: string;
  title: string;
};

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function truncate(text: string, max = 120): string {
  if (text.length <= max) return text;
  return `${text.slice(0, max - 1)}…`;
}

export function toText(value: unknown): string {
  if (value === undefined || value === null) return "";
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

export function getRecordValue(record: Record<string, unknown>, keys: string[]): unknown {
  for (const key of keys) {
    if (key in record) return record[key];
  }
  return undefined;
}

function recordStringArray(record: Record<string, unknown>, key: string): string[] {
  const value = record[key];
  if (!Array.isArray(value)) return [];
  return value.filter(
    (entry): entry is string => typeof entry === "string" && entry.trim().length > 0,
  );
}

function firstStringArrayValue(record: Record<string, unknown>, key: string): string | null {
  const values = recordStringArray(record, key);
  return values[0] ?? null;
}

type NativeGoogleToolKind =
  | "web-search"
  | "url-context"
  | "file-search"
  | "google-maps"
  | "mcp-server-tool";

function nativeGoogleToolKind(name: string): NativeGoogleToolKind | null {
  const normalized = name.toLowerCase();
  if (normalized === "nativewebsearch") return "web-search";
  if (normalized === "nativeurlcontext") return "url-context";
  if (normalized === "nativefilesearch") return "file-search";
  if (normalized === "nativegooglemaps") return "google-maps";
  if (normalized === "nativemcpservertool") return "mcp-server-tool";
  return null;
}

/** Generic tool-name humanization (apps may special-case names before calling this). */
export function humanizeToolName(name: string): string {
  const nativeKind = nativeGoogleToolKind(name);
  if (nativeKind === "web-search") {
    return "Web Search";
  }
  if (nativeKind === "url-context") {
    return "URL Context";
  }
  if (nativeKind === "file-search") {
    return "File Search";
  }
  if (nativeKind === "google-maps") {
    return "Google Maps";
  }
  if (nativeKind === "mcp-server-tool") {
    return "MCP Tool";
  }
  const compact = name.replace(/^tool[:._-]?/i, "");
  const withSpaces = compact.replace(/([a-z])([A-Z])/g, "$1 $2").replace(/[_-]+/g, " ");
  const trimmed = withSpaces.trim();
  if (!trimmed) return "Tool";
  return trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
}

function nativeWebSearchAction(value: unknown): Record<string, unknown> | null {
  if (!isRecord(value)) return null;
  if (isRecord(value.action)) return value.action;
  const actionType = getRecordValue(value, ["type"]);
  if (typeof actionType === "string" && actionType.trim().length > 0) {
    return value;
  }
  const queries = recordStringArray(value, "queries");
  if (queries.length > 0) {
    return {
      type: "search",
      ...(queries.length === 1 ? { query: queries[0] } : {}),
      queries,
    };
  }
  return null;
}

function nativeWebSearchActionSummary(action: Record<string, unknown>): string {
  const actionType = toText(getRecordValue(action, ["type"]))
    .trim()
    .toLowerCase();
  if (actionType === "search") {
    const query =
      getRecordValue(action, ["query", "q"]) ?? firstStringArrayValue(action, "queries");
    if (query) {
      return `Search: ${truncate(toText(query), 90)}`;
    }
    const queryCount = recordStringArray(action, "queries").length;
    return queryCount > 1 ? `Searches: ${queryCount}` : "Search completed";
  }
  if (actionType === "open_page") {
    const url = getRecordValue(action, ["url"]);
    return url ? `Opened: ${truncate(toText(url), 90)}` : "Opened page";
  }
  if (actionType === "find_in_page") {
    const pattern = getRecordValue(action, ["pattern", "query"]);
    const url = getRecordValue(action, ["url"]);
    if (pattern && url) {
      return `${truncate(`'${toText(pattern)}'`, 36)} in ${truncate(toText(url), 60)}`;
    }
    if (pattern) {
      return `Find: ${truncate(toText(pattern), 90)}`;
    }
    return "Find in page completed";
  }
  return "Searching the web";
}

/**
 * Argument summaries both apps render identically. Returns `null` when the
 * tool is not one of the shared cases so the caller can apply its own rules.
 */
export function summarizeSharedToolArgs(
  name: string,
  args: Record<string, unknown>,
): string | null {
  const nativeKind = nativeGoogleToolKind(name);
  if (nativeKind === "web-search") {
    const action = nativeWebSearchAction(args);
    return action ? nativeWebSearchActionSummary(action) : "Searching the web";
  }
  if (nativeKind === "url-context") {
    const urls = recordStringArray(args, "urls");
    if (urls.length === 1 && urls[0]) return `Reading: ${truncate(urls[0], 90)}`;
    if (urls.length > 1) return `Reading ${urls.length} URLs`;
    return "Reading URL context";
  }
  if (nativeKind === "file-search") {
    return "Searching files";
  }
  if (nativeKind === "google-maps") {
    const queries = recordStringArray(args, "queries");
    if (queries.length === 1 && queries[0]) return `Searching Maps: ${truncate(queries[0], 90)}`;
    if (queries.length > 1) return `Searching Maps: ${queries.length} queries`;
    return "Searching Google Maps";
  }
  if (nativeKind === "mcp-server-tool") {
    const tool = getRecordValue(args, ["name", "toolName"]);
    const server = getRecordValue(args, ["server_name", "serverName"]);
    if (tool && server) return `${truncate(toText(tool), 48)} on ${truncate(toText(server), 48)}`;
    if (tool) return truncate(toText(tool), 90);
    return "Calling MCP tool";
  }

  const base = name.toLowerCase();
  if (base === "websearch") {
    const query = getRecordValue(args, ["query", "q"]);
    return query ? `Searching for: ${truncate(toText(query), 90)}` : "";
  }
  if (base === "webfetch") {
    const url = getRecordValue(args, ["url"]);
    return url ? `Fetching: ${truncate(toText(url), 90)}` : "";
  }
  if (base === "glob") {
    const pattern = getRecordValue(args, ["pattern"]);
    return pattern ? `Pattern: ${truncate(toText(pattern), 90)}` : "";
  }
  if (base === "ask") {
    const question = getRecordValue(args, ["question"]);
    return question ? truncate(toText(question), 90) : "";
  }
  return null;
}

function summarizeAskResult(result: unknown): string | null {
  if (!isRecord(result)) return null;

  const directAnswer = getRecordValue(result, ["answer"]);
  if (typeof directAnswer === "string") {
    const trimmed = directAnswer.trim();
    if (!trimmed) return "No answer (rejected)";
    if (trimmed === ASK_SKIP_TOKEN) return "Skipped";
    return `Answer: ${truncate(trimmed, 90)}`;
  }

  const answers = getRecordValue(result, ["answers"]);
  if (!isRecord(answers)) return null;
  const normalizedAnswers = Object.values(answers)
    .filter((value): value is string => typeof value === "string")
    .map((value) => value.trim());

  if (normalizedAnswers.length === 0) return null;
  const nonEmpty = normalizedAnswers.filter((value) => value.length > 0);
  if (nonEmpty.length === 0) return "No answer (rejected)";

  if (nonEmpty.length === 1) {
    if (nonEmpty[0] === ASK_SKIP_TOKEN) return "Skipped";
    return `Answer: ${truncate(nonEmpty[0], 90)}`;
  }

  const skippedCount = nonEmpty.filter((value) => value === ASK_SKIP_TOKEN).length;
  if (skippedCount === nonEmpty.length) return `Skipped ${nonEmpty.length} questions`;
  if (skippedCount > 0) return `Answered ${nonEmpty.length} questions (${skippedCount} skipped)`;
  return `Answered ${nonEmpty.length} questions`;
}

function summarizeNativeGoogleToolResult(
  nativeKind: NativeGoogleToolKind,
  state: ToolFeedState,
  result: unknown,
): string {
  const waitingLabel =
    nativeKind === "url-context"
      ? "Reading URL context"
      : nativeKind === "file-search"
        ? "Searching files"
        : nativeKind === "google-maps"
          ? "Searching Google Maps"
          : nativeKind === "mcp-server-tool"
            ? "Calling MCP tool"
            : "Searching the web";
  if (state === "input-streaming" || state === "input-available") {
    return waitingLabel;
  }
  if (state === "approval-requested") {
    return "Waiting for approval";
  }
  if (state === "output-error" || state === "output-denied") {
    if (isRecord(result)) {
      const error = getRecordValue(result, ["error", "message", "reason"]);
      if (error) {
        return truncate(`Error: ${toText(error)}`, 90);
      }
    }
    if (state === "output-denied") return "Denied";
    if (nativeKind === "url-context") return "URL context failed";
    if (nativeKind === "file-search") return "File search failed";
    if (nativeKind === "google-maps") return "Google Maps search failed";
    if (nativeKind === "mcp-server-tool") return "MCP tool failed";
    return "Web search failed";
  }

  if (!isRecord(result)) return "Completed";

  if (nativeKind === "web-search") {
    const action = nativeWebSearchAction(result);
    if (action) return nativeWebSearchActionSummary(action);
    const queries = recordStringArray(result, "queries");
    if (queries.length === 1 && queries[0]) return `Search: ${truncate(queries[0], 90)}`;
    if (queries.length > 1) return `Searches: ${queries.length}`;
    return "Completed";
  }

  if (nativeKind === "file-search") {
    const retrievalCount = getRecordValue(result, ["retrievalCount"]);
    if (typeof retrievalCount === "number" && retrievalCount > 0) {
      return `Retrieved ${retrievalCount} chunks`;
    }
    const results = Array.isArray(result.results) ? result.results.length : 0;
    return results > 0 ? `File results: ${results}` : "File search completed";
  }
  if (nativeKind === "google-maps") {
    const placeCount = getRecordValue(result, ["placeCount"]);
    if (typeof placeCount === "number" && placeCount > 0) {
      return placeCount === 1 ? "1 place found" : `${placeCount} places found`;
    }
    const queries = recordStringArray(result, "queries");
    if (queries.length > 0) return `Maps searches: ${queries.length}`;
    return "Maps search completed";
  }
  if (nativeKind === "mcp-server-tool") {
    const text = getRecordValue(result, ["text"]);
    if (typeof text === "string" && text.trim()) return truncate(text.trim(), 90);
    const tool = getRecordValue(result, ["name"]);
    if (tool) return `${truncate(toText(tool), 60)} completed`;
    return "MCP tool completed";
  }

  const urls = recordStringArray(result, "urls");
  const urlResults = Array.isArray(result.results) ? result.results.length : 0;
  if (urls.length === 1 && urls[0]) return `Read: ${truncate(urls[0], 90)}`;
  if (urls.length > 1) return `Read ${urls.length} URLs`;
  if (urlResults > 0) return `URL results: ${urlResults}`;
  return "Completed";
}

/**
 * Result/state summary line. `summarizeAppResult` runs for successful record
 * results after the shared `ask` handling and before the generic fallbacks,
 * letting an app add tool-specific copy (return `null` to fall through).
 */
export function summarizeToolResult(
  name: string,
  state: ToolFeedState,
  result: unknown,
  summarizeAppResult?: (base: string, result: Record<string, unknown>) => string | null,
): string {
  const nativeKind = nativeGoogleToolKind(name);
  if (nativeKind) {
    return summarizeNativeGoogleToolResult(nativeKind, state, result);
  }

  if (state === "input-streaming") return "Capturing input…";
  if (state === "input-available") return "Running…";
  if (state === "approval-requested") return "Waiting for approval";
  if (state === "output-error" || state === "output-denied") {
    if (isRecord(result)) {
      const error = getRecordValue(result, ["error", "message", "reason"]);
      const prefix = state === "output-denied" ? "Denied" : "Error";
      if (error) return truncate(`${prefix}: ${toText(error)}`, 90);
    }
    return state === "output-denied" ? "Denied" : "Finished with an issue";
  }

  if (!isRecord(result)) return "Completed";

  const base = name.toLowerCase();
  if (base === "ask") {
    const askSummary = summarizeAskResult(result);
    if (askSummary) return askSummary;
  }
  const appSummary = summarizeAppResult?.(base, result);
  if (appSummary) return appSummary;

  const exitCode = getRecordValue(result, ["exitCode"]);
  if (exitCode !== undefined) return `Exit code: ${toText(exitCode)}`;

  const count = getRecordValue(result, ["count"]);
  if (count !== undefined) return `Items: ${toText(count)}`;

  const chars = getRecordValue(result, ["chars"]);
  if (chars !== undefined) return `Received ${toText(chars)} chars`;

  const ok = getRecordValue(result, ["ok"]);
  if (ok !== undefined) return ok ? "Completed successfully" : "Completed with warnings";

  const provider = getRecordValue(result, ["provider"]);
  if (provider !== undefined) return `Provider: ${toText(provider)}`;

  return "Completed";
}

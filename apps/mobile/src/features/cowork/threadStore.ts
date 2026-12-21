import { create } from "../../lib/createStore";

import {
  type ComposerAttachment,
  type ComposerSubmission,
  createComposerSubmission,
  hasComposerContent,
  sameComposerAttachments,
} from "./composer-policy";
import {
  clearAllOfflineWorkspaceCache,
  getOfflineCacheScope,
  retireOfflineCacheDesktop,
} from "./offlineCacheStorage";
import type {
  CoworkThread,
  ProjectedItem,
  SessionFeedItem,
  SessionSnapshotLike,
  WorkspaceSummary,
} from "./protocolTypes";
import { buildWorkspaceLookup } from "./remoteThreadBootstrap";
import type { PendingServerRequestIdentity } from "./server-request-identity";
import {
  applyAgentDelta,
  applyProjectedCompletion,
  applyProjectedStart,
  applyReasoningDelta,
} from "./snapshotReducer";
import {
  defaultThreadHomeUiState,
  type HomeSectionKey,
  normalizeHomeSectionOrder,
} from "./threadHomeModel";
import { saveThreadOfflineCache, type ThreadOfflineCache } from "./threadOfflineCache";
import { useWorkspaceStore } from "./workspaceStore";

export type MobileThreadSummary = {
  id: string;
  title: string;
  preview: string;
  updatedAt: string | null;
  cwd: string | null;
  workspaceId: string | null;
  workspaceName: string | null;
  workspaceKind: WorkspaceSummary["workspaceKind"] | null;
  feed: SessionFeedItem[];
  composerDraft: string;
  composerAttachments?: ComposerAttachment[];
  composerSubmission: ComposerSubmission | null;
  pendingPrompt: boolean;
  pendingServerRequest: PendingServerRequest | null;
};

export type ThreadFeedMutation = {
  kind: "hydrate" | "started" | "delta" | "completed" | "local" | "removed";
  revision: number;
};

export type PendingServerRequest = PendingServerRequestIdentity & { turnId?: string | null } & (
    | {
        kind: "ask";
        threadId: string;
        itemId: string;
        question: string;
        options: string[];
      }
    | {
        kind: "approval";
        threadId: string;
        itemId: string;
        command: string;
        reason: string;
        dangerous: boolean;
        detail?: string;
        category?: "filesystem" | "network";
      }
  );

type ThreadStoreState = {
  snapshots: Record<string, SessionSnapshotLike>;
  threads: MobileThreadSummary[];
  selectedThreadId: string | null;
  pendingRequests: Record<string, PendingServerRequest | null>;
  pendingRequestQueues: Record<string, PendingServerRequest[]>;
  activeTurnStartedAt: Record<string, string | null>;
  lastFeedMutationByThread: Record<string, ThreadFeedMutation>;
  expandedWorkspaceIds: Record<string, true>;
  sectionOrder: HomeSectionKey[];
  showAllChats: boolean;
  expandedProjectThreadLists: Record<string, true>;
  projectThreadFetchLimits: Record<string, number>;
  projectThreadTotals: Record<string, number>;
  oneOffChatWorkspaceLoadLimit: number;
  homeLoadPending: {
    chats: boolean;
    projects: Record<string, boolean>;
  };
  hydrateOfflineCache(cache: ThreadOfflineCache): void;
  hydrate(
    snapshot: SessionSnapshotLike,
    options?: {
      cwd?: string | null;
      preview?: string;
      workspaceByPath?: Map<string, WorkspaceSummary>;
    },
  ): void;
  appendStarted(threadId: string, item: ProjectedItem, ts: string): void;
  appendCompleted(threadId: string, item: ProjectedItem, ts: string): void;
  appendAgentDelta(threadId: string, itemId: string, delta: string, ts: string): void;
  appendReasoningDelta(
    threadId: string,
    itemId: string,
    mode: "reasoning" | "summary",
    delta: string,
    ts: string,
  ): void;
  currentFeed(threadId: string): SessionFeedItem[];
  seedThread(): void;
  promoteDraftThread(
    draftThreadId: string,
    remoteThread: CoworkThread,
    workspaceByPath?: Map<string, WorkspaceSummary>,
  ): void;
  getThread(threadId: string): MobileThreadSummary | null;
  getPendingRequest(threadId: string): PendingServerRequest | null;
  setPendingRequest(request: PendingServerRequest): void;
  clearPendingRequest(threadId: string, requestFingerprint?: string): void;
  expirePendingRequestsForTurn(threadId: string, turnId: string): void;
  selectThread(threadId: string): void;
  setComposerDraft(threadId: string, text: string): void;
  setComposerAttachments(threadId: string, attachments: ComposerAttachment[]): void;
  beginComposerSubmission(threadId: string, clientMessageId: string): ComposerSubmission | null;
  retryComposerSubmission(threadId: string): ComposerSubmission | null;
  failComposerSubmission(threadId: string, clientMessageId: string, error: string): void;
  cancelComposerSubmission(threadId: string, clientMessageId: string): boolean;
  acceptComposerSubmission(threadId: string, clientMessageId: string): void;
  submitComposer(threadId: string): void;
  appendOptimisticUserMessage(threadId: string, text: string, clientMessageId: string): void;
  removeOptimisticUserMessage(threadId: string, clientMessageId: string): void;
  interruptThread(threadId: string): void;
  clearAll(): void;
  syncRemoteThreads(
    remoteThreads: CoworkThread[],
    workspaceByPath?: Map<string, WorkspaceSummary>,
  ): void;
  clearPendingRequestsOnDisconnect(): void;
  markTurnStarted(threadId: string, startedAt: string): void;
  markTurnCompleted(threadId: string): void;
  getActiveTurnStartedAt(threadId: string): string | null;
  expandWorkspace(workspaceId: string): void;
  toggleWorkspaceExpanded(workspaceId: string): void;
  setSectionOrder(order: HomeSectionKey[]): void;
  toggleSectionOrder(): void;
  toggleShowAllChats(): void;
  toggleProjectThreadListExpanded(workspaceId: string): void;
  setProjectThreadTotals(totals: Record<string, number>): void;
  setProjectThreadFetchLimit(workspaceId: string, limit: number): void;
  setOneOffChatWorkspaceLoadLimit(limit: number): void;
  setHomeLoadPending(pending: {
    chats?: boolean;
    projectWorkspaceId?: string;
    projectPending?: boolean;
  }): void;
};

const THREAD_CACHE_PERSIST_INTERVAL_MS = 250;
const pendingThreadCacheWrites = new Map<string | null, ThreadStoreState>();
let threadCachePersistTimer: ReturnType<typeof setTimeout> | null = null;
let threadCachePersistInFlight: Promise<void> = Promise.resolve();

function recordFeedMutation(
  state: ThreadStoreState,
  threadId: string,
  kind: ThreadFeedMutation["kind"],
): Record<string, ThreadFeedMutation> {
  return {
    ...state.lastFeedMutationByThread,
    [threadId]: {
      kind,
      revision: (state.lastFeedMutationByThread[threadId]?.revision ?? 0) + 1,
    },
  };
}

function scheduleThreadCachePersist(getState: () => ThreadStoreState): void {
  pendingThreadCacheWrites.set(getOfflineCacheScope().desktopId, getState());
  if (threadCachePersistTimer !== null) return;
  threadCachePersistTimer = setTimeout(() => {
    threadCachePersistTimer = null;
    void flushThreadOfflineCache();
  }, THREAD_CACHE_PERSIST_INTERVAL_MS);
  (threadCachePersistTimer as { unref?: () => void }).unref?.();
}

export function flushThreadOfflineCache(): Promise<void> {
  if (threadCachePersistTimer !== null) {
    clearTimeout(threadCachePersistTimer);
    threadCachePersistTimer = null;
  }
  const pending = Array.from(pendingThreadCacheWrites.entries());
  pendingThreadCacheWrites.clear();
  if (pending.length === 0) return threadCachePersistInFlight;
  threadCachePersistInFlight = threadCachePersistInFlight.then(async () => {
    await Promise.all(
      pending.map(async ([desktopId, state]) => {
        await saveThreadOfflineCache(
          {
            threads: state.threads,
            snapshots: state.snapshots,
            expandedWorkspaceIds: state.expandedWorkspaceIds,
            sectionOrder: state.sectionOrder,
            showAllChats: state.showAllChats,
            expandedProjectThreadLists: state.expandedProjectThreadLists,
            projectThreadFetchLimits: state.projectThreadFetchLimits,
            projectThreadTotals: state.projectThreadTotals,
            oneOffChatWorkspaceLoadLimit: state.oneOffChatWorkspaceLoadLimit,
          },
          desktopId,
        ).catch((error: unknown) => {
          console.warn("[threadStore] Failed to persist offline conversations.", error);
        });
      }),
    );
  });
  return threadCachePersistInFlight;
}

export async function forgetDesktopOfflineCache(desktopId: string): Promise<void> {
  retireOfflineCacheDesktop(desktopId);
  pendingThreadCacheWrites.delete(desktopId);
  await threadCachePersistInFlight;
  await clearAllOfflineWorkspaceCache(desktopId);
}

function ensureThreadSnapshot(
  threadId: string,
  existing?: SessionSnapshotLike,
): SessionSnapshotLike {
  return (
    existing ?? {
      sessionId: threadId,
      title: "Thread",
      titleSource: "manual",
      provider: "opencode",
      model: "unknown",
      sessionKind: "primary",
      createdAt: new Date(0).toISOString(),
      updatedAt: new Date(0).toISOString(),
      messageCount: 0,
      lastEventSeq: 0,
      feed: [],
      agents: [],
      todos: [],
      hasPendingAsk: false,
      hasPendingApproval: false,
    }
  );
}

export function createThreadSummarySnapshot(thread: CoworkThread): SessionSnapshotLike {
  return {
    sessionId: thread.id,
    title: thread.title,
    titleSource: "manual",
    provider: thread.modelProvider,
    model: thread.model,
    sessionKind: "primary",
    createdAt: thread.createdAt,
    updatedAt: thread.updatedAt,
    messageCount: thread.messageCount,
    lastEventSeq: 0,
    feed: [],
    agents: [],
    todos: [],
    hasPendingAsk: thread.hasPendingAsk ?? false,
    hasPendingApproval: thread.hasPendingApproval ?? false,
  };
}

function resolveThreadWorkspace(
  cwd: string | null,
  workspaceByPath?: Map<string, WorkspaceSummary>,
): Pick<MobileThreadSummary, "workspaceId" | "workspaceName" | "workspaceKind"> {
  if (!cwd || !workspaceByPath) {
    return {
      workspaceId: null,
      workspaceName: null,
      workspaceKind: null,
    };
  }
  const workspace = workspaceByPath.get(cwd);
  if (!workspace) {
    return {
      workspaceId: null,
      workspaceName: null,
      workspaceKind: null,
    };
  }
  return {
    workspaceId: workspace.id,
    workspaceName: workspace.name,
    workspaceKind: workspace.workspaceKind ?? "project",
  };
}

function buildThreadSummary(
  threadId: string,
  snapshot: SessionSnapshotLike,
  composerDraft = "",
  composerAttachments: ComposerAttachment[] = [],
  composerSubmission: ComposerSubmission | null = null,
  pendingServerRequest: PendingServerRequest | null = null,
  cwd: string | null = null,
  workspaceByPath?: Map<string, WorkspaceSummary>,
  fallbackPreview?: string,
): MobileThreadSummary {
  const previewSource = snapshot.feed.at(-1);
  const workspace = resolveThreadWorkspace(cwd, workspaceByPath);
  const preview =
    previewSource && "text" in previewSource && typeof previewSource.text === "string"
      ? previewSource.text
      : previewSource && "line" in previewSource && typeof previewSource.line === "string"
        ? previewSource.line
        : fallbackPreview || "No activity yet.";
  return {
    id: threadId,
    title: snapshot.title,
    preview,
    updatedAt: snapshot.updatedAt || null,
    cwd,
    ...workspace,
    feed: snapshot.feed,
    composerDraft,
    composerAttachments,
    composerSubmission,
    pendingPrompt:
      snapshot.hasPendingAsk || snapshot.hasPendingApproval || pendingServerRequest !== null,
    pendingServerRequest,
  };
}

let cachedWorkspacesRef: WorkspaceSummary[] | null = null;
let cachedWorkspaceLookup: Map<string, WorkspaceSummary> | undefined;

function getDefaultWorkspaceLookup(): Map<string, WorkspaceSummary> | undefined {
  const workspaces = useWorkspaceStore.getState()?.workspaces;
  if (!Array.isArray(workspaces) || workspaces.length === 0) {
    cachedWorkspacesRef = null;
    cachedWorkspaceLookup = undefined;
    return undefined;
  }
  if (workspaces === cachedWorkspacesRef && cachedWorkspaceLookup) {
    return cachedWorkspaceLookup;
  }
  cachedWorkspacesRef = workspaces;
  cachedWorkspaceLookup = buildWorkspaceLookup(workspaces);
  return cachedWorkspaceLookup;
}

function updateThreadList(
  state: ThreadStoreState,
  threadId: string,
  snapshot: SessionSnapshotLike,
  composerDraft?: string,
  workspaceByPath?: Map<string, WorkspaceSummary>,
  cwd?: string | null,
  fallbackPreview?: string,
): MobileThreadSummary[] {
  const existingIndex = state.threads.findIndex((thread) => thread.id === threadId);
  const existing = existingIndex >= 0 ? state.threads[existingIndex] : undefined;
  const resolvedCwd = cwd ?? existing?.cwd ?? null;
  const needsWorkspaceLookup =
    workspaceByPath !== undefined || cwd !== undefined || !existing?.workspaceId;
  const resolvedWorkspaceByPath = needsWorkspaceLookup
    ? (workspaceByPath ?? getDefaultWorkspaceLookup())
    : undefined;
  const next = buildThreadSummary(
    threadId,
    snapshot,
    composerDraft ?? existing?.composerDraft ?? "",
    existing?.composerAttachments ?? [],
    existing?.composerSubmission ?? null,
    state.pendingRequests[threadId] ?? existing?.pendingServerRequest ?? null,
    resolvedCwd,
    resolvedWorkspaceByPath,
    fallbackPreview,
  );
  const merged: MobileThreadSummary = existing
    ? {
        ...next,
        cwd: next.cwd ?? existing.cwd,
        workspaceId: next.workspaceId ?? existing.workspaceId,
        workspaceName: next.workspaceName ?? existing.workspaceName,
        workspaceKind: next.workspaceKind ?? existing.workspaceKind,
      }
    : next;
  if (existingIndex === 0) {
    return [merged, ...state.threads.slice(1)];
  }
  const remaining =
    existingIndex > 0
      ? [...state.threads.slice(0, existingIndex), ...state.threads.slice(existingIndex + 1)]
      : state.threads;
  return [merged, ...remaining];
}

export const useThreadStore = create<ThreadStoreState>((set, get) => ({
  snapshots: {},
  threads: [],
  selectedThreadId: null,
  pendingRequests: {},
  pendingRequestQueues: {},
  activeTurnStartedAt: {},
  lastFeedMutationByThread: {},
  expandedWorkspaceIds: {},
  sectionOrder: defaultThreadHomeUiState().sectionOrder,
  showAllChats: false,
  expandedProjectThreadLists: {},
  projectThreadFetchLimits: {},
  projectThreadTotals: {},
  oneOffChatWorkspaceLoadLimit: defaultThreadHomeUiState().oneOffChatWorkspaceLoadLimit,
  homeLoadPending: { chats: false, projects: {} },
  hydrateOfflineCache(cache) {
    set((state) => {
      const cachedThreads = cache.threads.map((thread) => ({
        ...thread,
        pendingPrompt: false,
        pendingServerRequest: null,
      }));
      const cachedIds = new Set(cachedThreads.map((thread) => thread.id));
      const cachedSnapshots = Object.fromEntries(
        Object.entries(cache.snapshots).filter(([threadId]) => cachedIds.has(threadId)),
      );
      const existingIds = new Set(state.threads.map((thread) => thread.id));
      const mergedThreads = [
        ...state.threads,
        ...cachedThreads.filter((thread) => !existingIds.has(thread.id)),
      ];
      return {
        snapshots: {
          ...cachedSnapshots,
          ...state.snapshots,
        },
        threads: mergedThreads,
        selectedThreadId:
          state.selectedThreadId &&
          mergedThreads.some((thread) => thread.id === state.selectedThreadId)
            ? state.selectedThreadId
            : (mergedThreads[0]?.id ?? null),
        pendingRequests: state.pendingRequests,
        pendingRequestQueues: state.pendingRequestQueues,
        activeTurnStartedAt: state.activeTurnStartedAt,
        lastFeedMutationByThread: state.lastFeedMutationByThread,
        expandedWorkspaceIds: {
          ...state.expandedWorkspaceIds,
          ...cache.expandedWorkspaceIds,
        },
        sectionOrder: normalizeHomeSectionOrder(cache.sectionOrder),
        showAllChats: cache.showAllChats,
        expandedProjectThreadLists: cache.expandedProjectThreadLists,
        projectThreadFetchLimits: cache.projectThreadFetchLimits,
        projectThreadTotals: cache.projectThreadTotals,
        oneOffChatWorkspaceLoadLimit: cache.oneOffChatWorkspaceLoadLimit,
      };
    });
  },
  hydrate(snapshot, options) {
    set((state) => {
      const existingSnapshot = state.snapshots[snapshot.sessionId];
      const mergedSnapshot = {
        ...snapshot,
        feed:
          snapshot.feed.length === 0 && existingSnapshot ? existingSnapshot.feed : snapshot.feed,
        lastEventSeq:
          snapshot.feed.length === 0 && existingSnapshot
            ? existingSnapshot.lastEventSeq
            : snapshot.lastEventSeq,
        todos:
          snapshot.todos.length === 0 && existingSnapshot ? existingSnapshot.todos : snapshot.todos,
        agents:
          snapshot.agents.length === 0 && existingSnapshot
            ? existingSnapshot.agents
            : snapshot.agents,
      };
      return {
        snapshots: {
          ...state.snapshots,
          [snapshot.sessionId]: mergedSnapshot,
        },
        threads: updateThreadList(
          state,
          snapshot.sessionId,
          mergedSnapshot,
          undefined,
          options?.workspaceByPath,
          options?.cwd,
          options?.preview,
        ),
        selectedThreadId: state.selectedThreadId ?? snapshot.sessionId,
        lastFeedMutationByThread: recordFeedMutation(state, snapshot.sessionId, "hydrate"),
      };
    });
    scheduleThreadCachePersist(get);
  },
  appendStarted(threadId, item, ts) {
    set((state) => {
      const snapshot = ensureThreadSnapshot(threadId, state.snapshots[threadId]);
      const nextState = applyProjectedStart(
        { feed: snapshot.feed, lastEventSeq: snapshot.lastEventSeq },
        item,
        ts,
        snapshot.lastEventSeq + 1,
      );
      const nextSnapshot = {
        ...snapshot,
        feed: nextState.feed,
        lastEventSeq: nextState.lastEventSeq,
      };
      return {
        snapshots: {
          ...state.snapshots,
          [threadId]: nextSnapshot,
        },
        threads: updateThreadList(state, threadId, nextSnapshot),
        lastFeedMutationByThread: recordFeedMutation(state, threadId, "started"),
      };
    });
    scheduleThreadCachePersist(get);
  },
  appendCompleted(threadId, item, ts) {
    set((state) => {
      const snapshot = ensureThreadSnapshot(threadId, state.snapshots[threadId]);
      const nextState = applyProjectedCompletion(
        { feed: snapshot.feed, lastEventSeq: snapshot.lastEventSeq },
        item,
        ts,
        snapshot.lastEventSeq + 1,
      );
      const nextSnapshot = {
        ...snapshot,
        feed: nextState.feed,
        lastEventSeq: nextState.lastEventSeq,
      };
      return {
        snapshots: {
          ...state.snapshots,
          [threadId]: nextSnapshot,
        },
        threads: updateThreadList(state, threadId, nextSnapshot),
        lastFeedMutationByThread: recordFeedMutation(state, threadId, "completed"),
      };
    });
    scheduleThreadCachePersist(get);
  },
  appendAgentDelta(threadId, itemId, delta, ts) {
    set((state) => {
      const snapshot = ensureThreadSnapshot(threadId, state.snapshots[threadId]);
      const nextState = applyAgentDelta(
        { feed: snapshot.feed, lastEventSeq: snapshot.lastEventSeq },
        itemId,
        delta,
        ts,
        snapshot.lastEventSeq + 1,
      );
      const nextSnapshot = {
        ...snapshot,
        feed: nextState.feed,
        lastEventSeq: nextState.lastEventSeq,
      };
      return {
        snapshots: {
          ...state.snapshots,
          [threadId]: nextSnapshot,
        },
        threads: updateThreadList(state, threadId, nextSnapshot),
        lastFeedMutationByThread: recordFeedMutation(state, threadId, "delta"),
      };
    });
    scheduleThreadCachePersist(get);
  },
  appendReasoningDelta(threadId, itemId, mode, delta, ts) {
    set((state) => {
      const snapshot = ensureThreadSnapshot(threadId, state.snapshots[threadId]);
      const nextState = applyReasoningDelta(
        { feed: snapshot.feed, lastEventSeq: snapshot.lastEventSeq },
        itemId,
        mode,
        delta,
        ts,
        snapshot.lastEventSeq + 1,
      );
      const nextSnapshot = {
        ...snapshot,
        feed: nextState.feed,
        lastEventSeq: nextState.lastEventSeq,
      };
      return {
        snapshots: {
          ...state.snapshots,
          [threadId]: nextSnapshot,
        },
        threads: updateThreadList(state, threadId, nextSnapshot),
        lastFeedMutationByThread: recordFeedMutation(state, threadId, "delta"),
      };
    });
    scheduleThreadCachePersist(get);
  },
  currentFeed(threadId) {
    return get().snapshots[threadId]?.feed ?? [];
  },
  seedThread() {
    const threadId = `draft-${(globalThis as { crypto: { randomUUID: () => string } }).crypto.randomUUID()}`;
    const snapshot = ensureThreadSnapshot(threadId);
    const nextSnapshot: SessionSnapshotLike = {
      ...snapshot,
      title: "New chat",
      feed: [],
      messageCount: 0,
      updatedAt: new Date().toISOString(),
    };
    set((state) => ({
      snapshots: {
        ...state.snapshots,
        [threadId]: nextSnapshot,
      },
      threads: updateThreadList(state, threadId, nextSnapshot),
      selectedThreadId: threadId,
    }));
    scheduleThreadCachePersist(get);
  },
  promoteDraftThread(draftThreadId, remoteThread, workspaceByPath) {
    set((state) => {
      const draft = state.threads.find((thread) => thread.id === draftThreadId);
      if (!draft) return state;

      const existingRemote = state.threads.find((thread) => thread.id === remoteThread.id);
      const existingSnapshot = state.snapshots[remoteThread.id];
      const snapshot: SessionSnapshotLike = {
        ...ensureThreadSnapshot(remoteThread.id, existingSnapshot),
        sessionId: remoteThread.id,
        title: remoteThread.title,
        provider: remoteThread.modelProvider,
        model: remoteThread.model,
        createdAt: remoteThread.createdAt,
        updatedAt: remoteThread.updatedAt,
        messageCount: remoteThread.messageCount,
        lastEventSeq: existingSnapshot?.feed.length ? existingSnapshot.lastEventSeq : 0,
      };
      const resolvedCwd = remoteThread.cwd ?? existingRemote?.cwd ?? draft.cwd ?? null;
      const promoted = buildThreadSummary(
        remoteThread.id,
        snapshot,
        draft.composerDraft,
        draft.composerAttachments,
        draft.composerSubmission,
        state.pendingRequests[remoteThread.id] ?? null,
        resolvedCwd,
        workspaceByPath ?? getDefaultWorkspaceLookup(),
        remoteThread.preview,
      );

      return {
        snapshots: {
          ...Object.fromEntries(
            Object.entries(state.snapshots).filter(([threadId]) => threadId !== draftThreadId),
          ),
          [remoteThread.id]: snapshot,
        },
        threads: [
          {
            ...promoted,
            workspaceId: promoted.workspaceId ?? existingRemote?.workspaceId ?? draft.workspaceId,
            workspaceName:
              promoted.workspaceName ?? existingRemote?.workspaceName ?? draft.workspaceName,
            workspaceKind:
              promoted.workspaceKind ?? existingRemote?.workspaceKind ?? draft.workspaceKind,
          },
          ...state.threads.filter(
            (thread) => thread.id !== draftThreadId && thread.id !== remoteThread.id,
          ),
        ],
        selectedThreadId:
          state.selectedThreadId === draftThreadId ? remoteThread.id : state.selectedThreadId,
        pendingRequests: Object.fromEntries(
          Object.entries(state.pendingRequests).filter(([threadId]) => threadId !== draftThreadId),
        ),
      };
    });
    scheduleThreadCachePersist(get);
  },
  getThread(threadId) {
    return get().threads.find((entry) => entry.id === threadId) ?? null;
  },
  getPendingRequest(threadId) {
    return get().pendingRequests[threadId] ?? null;
  },
  setPendingRequest(request) {
    set((state) => {
      const current = state.pendingRequests[request.threadId];
      const existingQueue = current
        ? (state.pendingRequestQueues[request.threadId] ?? [current])
        : [];
      const existingIndex = existingQueue.findIndex(
        (entry) => entry.requestFingerprint === request.requestFingerprint,
      );
      const queue =
        existingIndex < 0
          ? [...existingQueue, request]
          : existingQueue.map((entry, index) => (index === existingIndex ? request : entry));
      const visibleRequest = queue[0] ?? request;

      return {
        pendingRequests: {
          ...state.pendingRequests,
          [request.threadId]: visibleRequest,
        },
        pendingRequestQueues: {
          ...state.pendingRequestQueues,
          [request.threadId]: queue,
        },
        threads: state.threads.map((thread) =>
          thread.id === request.threadId
            ? { ...thread, pendingPrompt: true, pendingServerRequest: visibleRequest }
            : thread,
        ),
      };
    });
  },
  clearPendingRequest(threadId, requestFingerprint) {
    set((state) => {
      const current = state.pendingRequests[threadId];
      if (!current) return state;

      const queue = state.pendingRequestQueues[threadId] ?? [current];
      const fingerprint = requestFingerprint ?? current.requestFingerprint;
      if (!queue.some((request) => request.requestFingerprint === fingerprint)) {
        return state;
      }

      const remaining = queue.filter((request) => request.requestFingerprint !== fingerprint);
      const next = remaining[0] ?? null;

      return {
        pendingRequests: {
          ...state.pendingRequests,
          [threadId]: next,
        },
        pendingRequestQueues: {
          ...state.pendingRequestQueues,
          [threadId]: remaining,
        },
        threads: state.threads.map((thread) =>
          thread.id === threadId
            ? {
                ...thread,
                pendingPrompt:
                  next !== null ||
                  state.snapshots[threadId]?.hasPendingAsk ||
                  state.snapshots[threadId]?.hasPendingApproval ||
                  false,
                pendingServerRequest: next,
              }
            : thread,
        ),
      };
    });
  },
  expirePendingRequestsForTurn(threadId, turnId) {
    set((state) => {
      const current = state.pendingRequests[threadId];
      const snapshot = state.snapshots[threadId];
      if (!current) {
        const thread = state.threads.find((entry) => entry.id === threadId);
        if (!snapshot?.hasPendingAsk && !snapshot?.hasPendingApproval && !thread?.pendingPrompt) {
          return state;
        }
        return {
          snapshots: snapshot
            ? {
                ...state.snapshots,
                [threadId]: {
                  ...snapshot,
                  hasPendingAsk: false,
                  hasPendingApproval: false,
                },
              }
            : state.snapshots,
          threads: state.threads.map((entry) =>
            entry.id === threadId
              ? { ...entry, pendingPrompt: false, pendingServerRequest: null }
              : entry,
          ),
        };
      }

      const queue = state.pendingRequestQueues[threadId] ?? [current];
      const remaining = queue.filter(
        (request) => request.turnId !== turnId && request.turnId != null,
      );
      if (remaining.length === queue.length) return state;

      const next = remaining[0] ?? null;
      const hasPendingAsk = remaining.some((request) => request.kind === "ask");
      const hasPendingApproval = remaining.some((request) => request.kind === "approval");

      return {
        pendingRequests: {
          ...state.pendingRequests,
          [threadId]: next,
        },
        pendingRequestQueues: {
          ...state.pendingRequestQueues,
          [threadId]: remaining,
        },
        snapshots: snapshot
          ? {
              ...state.snapshots,
              [threadId]: {
                ...snapshot,
                hasPendingAsk,
                hasPendingApproval,
              },
            }
          : state.snapshots,
        threads: state.threads.map((thread) =>
          thread.id === threadId
            ? {
                ...thread,
                pendingPrompt: next !== null,
                pendingServerRequest: next,
              }
            : thread,
        ),
      };
    });
  },
  selectThread(threadId) {
    set({ selectedThreadId: threadId });
  },
  setComposerDraft(threadId, text) {
    set((state) => ({
      threads: state.threads.map((thread) =>
        thread.id === threadId ? { ...thread, composerDraft: text } : thread,
      ),
      selectedThreadId: threadId,
    }));
    scheduleThreadCachePersist(get);
  },
  setComposerAttachments(threadId, attachments) {
    set((state) => ({
      threads: state.threads.map((thread) =>
        thread.id === threadId
          ? {
              ...thread,
              composerAttachments: attachments.map((attachment) => ({ ...attachment })),
            }
          : thread,
      ),
      selectedThreadId: threadId,
    }));
    scheduleThreadCachePersist(get);
  },
  beginComposerSubmission(threadId, clientMessageId) {
    const thread = get().threads.find((entry) => entry.id === threadId);
    const composerAttachments = thread?.composerAttachments ?? [];
    if (
      !thread ||
      thread.composerSubmission !== null ||
      !hasComposerContent(thread.composerDraft, composerAttachments)
    ) {
      return null;
    }
    const submission = createComposerSubmission({
      clientMessageId,
      text: thread.composerDraft,
      attachments: composerAttachments,
    });
    set((state) => ({
      threads: state.threads.map((entry) =>
        entry.id === threadId ? { ...entry, composerSubmission: submission } : entry,
      ),
    }));
    scheduleThreadCachePersist(get);
    return submission;
  },
  retryComposerSubmission(threadId) {
    const thread = get().threads.find((entry) => entry.id === threadId);
    if (thread?.composerSubmission?.status !== "failed") {
      return null;
    }
    const submission: ComposerSubmission = {
      ...thread.composerSubmission,
      attachments: thread.composerSubmission.attachments.map((attachment) => ({
        ...attachment,
      })),
      status: "submitting",
      error: null,
    };
    set((state) => ({
      threads: state.threads.map((entry) =>
        entry.id === threadId ? { ...entry, composerSubmission: submission } : entry,
      ),
    }));
    scheduleThreadCachePersist(get);
    return submission;
  },
  failComposerSubmission(threadId, clientMessageId, error) {
    set((state) => ({
      threads: state.threads.map((thread) =>
        thread.id === threadId && thread.composerSubmission?.clientMessageId === clientMessageId
          ? {
              ...thread,
              composerSubmission: {
                ...thread.composerSubmission,
                status: "failed",
                error,
              },
            }
          : thread,
      ),
    }));
    scheduleThreadCachePersist(get);
  },
  cancelComposerSubmission(threadId, clientMessageId) {
    let cancelled = false;
    set((state) => ({
      threads: state.threads.map((thread) => {
        if (
          thread.id !== threadId ||
          thread.composerSubmission?.clientMessageId !== clientMessageId
        ) {
          return thread;
        }
        cancelled = true;
        return { ...thread, composerSubmission: null };
      }),
    }));
    if (cancelled) scheduleThreadCachePersist(get);
    return cancelled;
  },
  acceptComposerSubmission(threadId, clientMessageId) {
    set((state) => ({
      threads: state.threads.map((thread) => {
        const submission = thread.composerSubmission;
        if (thread.id !== threadId || submission?.clientMessageId !== clientMessageId) {
          return thread;
        }
        const composerAttachments = thread.composerAttachments ?? [];
        return {
          ...thread,
          composerDraft: thread.composerDraft === submission.text ? "" : thread.composerDraft,
          composerAttachments: sameComposerAttachments(composerAttachments, submission.attachments)
            ? []
            : composerAttachments,
          composerSubmission: null,
        };
      }),
    }));
    scheduleThreadCachePersist(get);
  },
  submitComposer(threadId) {
    const state = get();
    const thread = state.threads.find((entry) => entry.id === threadId);
    const draft = thread?.composerDraft.trim() ?? "";
    if (!draft) {
      return;
    }
    const userItem: SessionFeedItem = {
      id: `${threadId}:user:${Date.now()}`,
      kind: "message",
      role: "user",
      ts: new Date().toISOString(),
      text: draft,
    };
    set((current) => {
      const snapshot = ensureThreadSnapshot(threadId, current.snapshots[threadId]);
      const nextSnapshot = {
        ...snapshot,
        feed: [...snapshot.feed, userItem],
      };
      return {
        snapshots: {
          ...current.snapshots,
          [threadId]: nextSnapshot,
        },
        threads: updateThreadList(current, threadId, nextSnapshot, ""),
        lastFeedMutationByThread: recordFeedMutation(current, threadId, "local"),
      };
    });
    scheduleThreadCachePersist(get);
  },
  appendOptimisticUserMessage(threadId, text, clientMessageId) {
    const userItem: SessionFeedItem = {
      id: clientMessageId,
      kind: "message",
      role: "user",
      ts: new Date().toISOString(),
      text,
      clientMessageId,
    };
    set((current) => {
      const snapshot = ensureThreadSnapshot(threadId, current.snapshots[threadId]);
      if (
        snapshot.feed.some(
          (item) =>
            item.id === clientMessageId ||
            (item.kind === "message" &&
              item.role === "user" &&
              "clientMessageId" in item &&
              item.clientMessageId === clientMessageId),
        )
      ) {
        return current;
      }
      const nextSnapshot = {
        ...snapshot,
        feed: [...snapshot.feed, userItem],
      };
      return {
        snapshots: {
          ...current.snapshots,
          [threadId]: nextSnapshot,
        },
        threads: updateThreadList(current, threadId, nextSnapshot),
        lastFeedMutationByThread: recordFeedMutation(current, threadId, "local"),
      };
    });
    scheduleThreadCachePersist(get);
  },
  removeOptimisticUserMessage(threadId, clientMessageId) {
    set((current) => {
      const snapshot = current.snapshots[threadId];
      if (!snapshot?.feed.some((item) => item.id === clientMessageId)) {
        return current;
      }
      const nextSnapshot = {
        ...snapshot,
        feed: snapshot.feed.filter((item) => item.id !== clientMessageId),
      };
      return {
        snapshots: {
          ...current.snapshots,
          [threadId]: nextSnapshot,
        },
        threads: updateThreadList(current, threadId, nextSnapshot),
        lastFeedMutationByThread: recordFeedMutation(current, threadId, "removed"),
      };
    });
    scheduleThreadCachePersist(get);
  },
  interruptThread(threadId) {
    set((state) => ({
      activeTurnStartedAt: { ...state.activeTurnStartedAt, [threadId]: null },
    }));
  },
  clearAll() {
    set((state) => {
      const nextThreads = state.threads.filter((t) => t.id.startsWith("draft-"));
      const nextSnapshots: Record<string, SessionSnapshotLike> = {};
      const nextPendingRequests: Record<string, PendingServerRequest | null> = {};
      const nextFeedMutations: Record<string, ThreadFeedMutation> = {};

      for (const t of nextThreads) {
        if (state.snapshots[t.id]) {
          nextSnapshots[t.id] = state.snapshots[t.id];
        }
        if (state.pendingRequests[t.id]) {
          nextPendingRequests[t.id] = state.pendingRequests[t.id];
        }
        if (state.lastFeedMutationByThread[t.id]) {
          nextFeedMutations[t.id] = state.lastFeedMutationByThread[t.id];
        }
      }

      const nextSelectedThreadId =
        state.selectedThreadId && nextThreads.some((t) => t.id === state.selectedThreadId)
          ? state.selectedThreadId
          : (nextThreads[0]?.id ?? null);

      return {
        snapshots: nextSnapshots,
        threads: nextThreads,
        selectedThreadId: nextSelectedThreadId,
        pendingRequests: nextPendingRequests,
        lastFeedMutationByThread: nextFeedMutations,
      };
    });
    scheduleThreadCachePersist(get);
  },
  syncRemoteThreads(remoteThreads, workspaceByPath) {
    set((state) => {
      const remoteIds = new Set<string>();
      const nextSnapshots: Record<string, SessionSnapshotLike> = {};
      const nextPendingRequests: Record<string, PendingServerRequest | null> = {};
      const nextThreads: MobileThreadSummary[] = [];

      // 1. Preserve local draft threads
      const localDraftThreads = state.threads.filter((t) => t.id.startsWith("draft-"));
      for (const t of localDraftThreads) {
        nextThreads.push(t);
        if (state.snapshots[t.id]) {
          nextSnapshots[t.id] = state.snapshots[t.id];
        }
        if (state.pendingRequests[t.id]) {
          nextPendingRequests[t.id] = state.pendingRequests[t.id];
        }
      }

      // 2. Process remote threads returned by the server
      for (const rt of remoteThreads) {
        remoteIds.add(rt.id);
        const existingSnapshot = state.snapshots[rt.id];
        const existingThread = state.threads.find((t) => t.id === rt.id);

        const baseSnapshot = existingSnapshot ?? createThreadSummarySnapshot(rt);

        const snapshot: SessionSnapshotLike = {
          ...baseSnapshot,
          title: rt.title,
          provider: rt.modelProvider,
          model: rt.model,
          createdAt: rt.createdAt,
          updatedAt: rt.updatedAt,
          messageCount: rt.messageCount,
          lastEventSeq: existingSnapshot?.lastEventSeq ?? 0,
          hasPendingAsk: rt.hasPendingAsk ?? baseSnapshot.hasPendingAsk,
          hasPendingApproval: rt.hasPendingApproval ?? baseSnapshot.hasPendingApproval,
        };

        nextSnapshots[rt.id] = snapshot;

        if (state.pendingRequests[rt.id]) {
          nextPendingRequests[rt.id] = state.pendingRequests[rt.id];
        }

        const composerDraft = existingThread?.composerDraft ?? "";
        const composerAttachments = existingThread?.composerAttachments ?? [];
        const composerSubmission = existingThread?.composerSubmission ?? null;
        const pendingServerRequest =
          state.pendingRequests[rt.id] ?? existingThread?.pendingServerRequest ?? null;

        nextThreads.push(
          buildThreadSummary(
            rt.id,
            snapshot,
            composerDraft,
            composerAttachments,
            composerSubmission,
            pendingServerRequest,
            rt.cwd ?? null,
            workspaceByPath,
            rt.preview,
          ),
        );
      }

      // 3. Keep locally hydrated threads that fall outside the bounded remote fetch.
      for (const existingThread of state.threads) {
        if (existingThread.id.startsWith("draft-")) continue;
        if (remoteIds.has(existingThread.id)) continue;
        if (nextThreads.some((thread) => thread.id === existingThread.id)) continue;

        const existingSnapshot = state.snapshots[existingThread.id];
        if (!existingSnapshot) continue;

        nextSnapshots[existingThread.id] = existingSnapshot;
        if (state.pendingRequests[existingThread.id]) {
          nextPendingRequests[existingThread.id] = state.pendingRequests[existingThread.id];
        }
        nextThreads.push(
          existingThread.workspaceId === null && existingThread.cwd && workspaceByPath
            ? {
                ...existingThread,
                ...resolveThreadWorkspace(existingThread.cwd, workspaceByPath),
              }
            : existingThread,
        );
      }

      const allNextIds = new Set(nextThreads.map((t) => t.id));
      const nextSelectedThreadId =
        state.selectedThreadId && allNextIds.has(state.selectedThreadId)
          ? state.selectedThreadId
          : (nextThreads[0]?.id ?? null);

      return {
        snapshots: nextSnapshots,
        threads: nextThreads,
        selectedThreadId: nextSelectedThreadId,
        pendingRequests: nextPendingRequests,
        expandedWorkspaceIds: state.expandedWorkspaceIds,
        sectionOrder: state.sectionOrder,
        showAllChats: state.showAllChats,
        expandedProjectThreadLists: state.expandedProjectThreadLists,
        projectThreadFetchLimits: state.projectThreadFetchLimits,
        projectThreadTotals: state.projectThreadTotals,
        oneOffChatWorkspaceLoadLimit: state.oneOffChatWorkspaceLoadLimit,
        homeLoadPending: state.homeLoadPending,
      };
    });
    scheduleThreadCachePersist(get);
  },
  clearPendingRequestsOnDisconnect() {
    set((state) => {
      const nextSnapshots = { ...state.snapshots };
      for (const id of Object.keys(nextSnapshots)) {
        const snap = nextSnapshots[id];
        if (snap) {
          nextSnapshots[id] = {
            ...snap,
            hasPendingAsk: false,
            hasPendingApproval: false,
          };
        }
      }
      return {
        pendingRequests: {},
        pendingRequestQueues: {},
        activeTurnStartedAt: {},
        snapshots: nextSnapshots,
        threads: state.threads.map((thread) => ({
          ...thread,
          pendingPrompt: false,
          pendingServerRequest: null,
        })),
      };
    });
    scheduleThreadCachePersist(get);
  },
  markTurnStarted(threadId, startedAt) {
    set((state) => ({
      activeTurnStartedAt: {
        ...state.activeTurnStartedAt,
        [threadId]: startedAt,
      },
    }));
  },
  markTurnCompleted(threadId) {
    set((state) => ({
      activeTurnStartedAt: {
        ...state.activeTurnStartedAt,
        [threadId]: null,
      },
    }));
  },
  getActiveTurnStartedAt(threadId) {
    return get().activeTurnStartedAt[threadId] ?? null;
  },
  expandWorkspace(workspaceId) {
    set((state) => ({
      expandedWorkspaceIds: {
        ...state.expandedWorkspaceIds,
        [workspaceId]: true,
      },
    }));
    scheduleThreadCachePersist(get);
  },
  toggleWorkspaceExpanded(workspaceId) {
    set((state) => {
      const next = { ...state.expandedWorkspaceIds };
      if (next[workspaceId]) {
        delete next[workspaceId];
      } else {
        next[workspaceId] = true;
      }
      return { expandedWorkspaceIds: next };
    });
    scheduleThreadCachePersist(get);
  },
  setSectionOrder(order) {
    set({ sectionOrder: normalizeHomeSectionOrder(order) });
    scheduleThreadCachePersist(get);
  },
  toggleSectionOrder() {
    set((state) => ({
      sectionOrder:
        normalizeHomeSectionOrder(state.sectionOrder)[0] === "chats"
          ? (["projects", "chats"] as HomeSectionKey[])
          : (["chats", "projects"] as HomeSectionKey[]),
    }));
    scheduleThreadCachePersist(get);
  },
  toggleShowAllChats() {
    set((state) => ({ showAllChats: !state.showAllChats }));
    scheduleThreadCachePersist(get);
  },
  toggleProjectThreadListExpanded(workspaceId) {
    set((state) => {
      const next = { ...state.expandedProjectThreadLists };
      if (next[workspaceId]) {
        delete next[workspaceId];
      } else {
        next[workspaceId] = true;
      }
      return { expandedProjectThreadLists: next };
    });
    scheduleThreadCachePersist(get);
  },
  setProjectThreadTotals(totals) {
    set((state) => ({
      projectThreadTotals: {
        ...state.projectThreadTotals,
        ...totals,
      },
    }));
    scheduleThreadCachePersist(get);
  },
  setProjectThreadFetchLimit(workspaceId, limit) {
    set((state) => ({
      projectThreadFetchLimits: {
        ...state.projectThreadFetchLimits,
        [workspaceId]: limit,
      },
    }));
    scheduleThreadCachePersist(get);
  },
  setOneOffChatWorkspaceLoadLimit(limit) {
    set({ oneOffChatWorkspaceLoadLimit: limit });
    scheduleThreadCachePersist(get);
  },
  setHomeLoadPending(pending) {
    set((state) => {
      const nextProjects = { ...state.homeLoadPending.projects };
      if (pending.projectWorkspaceId !== undefined && pending.projectPending !== undefined) {
        if (pending.projectPending) {
          nextProjects[pending.projectWorkspaceId] = true;
        } else {
          delete nextProjects[pending.projectWorkspaceId];
        }
      }
      return {
        homeLoadPending: {
          chats: pending.chats ?? state.homeLoadPending.chats,
          projects: nextProjects,
        },
      };
    });
  },
}));

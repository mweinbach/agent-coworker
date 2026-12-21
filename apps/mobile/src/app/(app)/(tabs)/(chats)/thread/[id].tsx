import { Stack, useLocalSearchParams, useRouter } from "expo-router";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  FlatList,
  KeyboardAvoidingView,
  type LayoutChangeEvent,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
  Pressable,
  Text,
  View,
} from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";

import { ComposerBar } from "@/components/ComposerBar";
import { PendingRequestCard } from "@/components/thread/pending-request-card";
import { SubagentBar } from "@/components/thread/subagent-bar";
import { ThreadRenderItem } from "@/components/thread/thread-render-item";
import { Screen } from "@/components/ui/screen";
import { StatusPill } from "@/components/ui/status-pill";
import { toolbarIcon } from "@/components/ui/toolbar-icon";
import {
  minimumTouchTarget,
  useAccessibilityAnnouncement,
  useReducedMotionEnabled,
} from "@/features/accessibility/mobile-accessibility";
import {
  buildChatRenderItems,
  latestRetryableActivityGroupId,
  streamingAssistantMessageId,
} from "@/features/cowork/activityGroups";
import {
  type ComposerSubmission,
  getComposerPolicy,
  hasComposerContent,
  toComposerTurnInput,
} from "@/features/cowork/composer-policy";
import { filterFeedForDisplay } from "@/features/cowork/feedDisplay";
import { getMobileListPerformanceContract } from "@/features/cowork/mobilePerformanceContracts";
import {
  describeComposerCapabilityAvailability,
  resolveComposerCapabilityAvailability,
} from "@/features/cowork/model-capability-availability";
import { useProviderStore } from "@/features/cowork/providerStore";
import { getActiveCoworkJsonRpcClient } from "@/features/cowork/runtimeClient";
import {
  copyPendingServerRequestIdentity,
  hasPendingServerRequestIdentity,
  type PendingServerRequestIdentity,
} from "@/features/cowork/server-request-identity";
import {
  buildThreadDetailList,
  type ThreadDetailListItem,
} from "@/features/cowork/threadListModel";
import {
  beginThreadProgrammaticMomentum,
  beginThreadProgrammaticScroll,
  finishThreadProgrammaticScroll,
  initialThreadProgrammaticScrollGuard,
  isThreadProgrammaticScrollActive,
  shouldApplyThreadUserScroll,
  shouldFinishInstantThreadScroll,
} from "@/features/cowork/threadProgrammaticScrollGuard";
import {
  changedThreadRows,
  initialThreadScrollState,
  measuredThreadDistanceFromBottom,
  reduceThreadScrollState,
  shouldFollowChangedRows,
  THREAD_NEAR_TAIL_THRESHOLD_PX,
  type ThreadRowRevision,
  type ThreadScrollEvent,
  type ThreadScrollMetrics,
} from "@/features/cowork/threadScrollState";
import { useThreadStore } from "@/features/cowork/threadStore";
import { useWorkspaceStore } from "@/features/cowork/workspaceStore";
import { usePairingStore } from "@/features/pairing/pairingStore";
import { useDisplayPreferencesStore } from "@/features/preferences/displayPreferencesStore";
import { useAppTheme } from "@/theme/use-app-theme";
import { HIDDEN_RETRY_TURN_PROMPT } from "../../../../../../../../src/shared/chatRetry";

type ThreadActionError =
  | { kind: "load"; message: string }
  | { kind: "send"; message: string }
  | {
      kind: "respond";
      message: string;
      response: {
        identity: PendingServerRequestIdentity;
        result: unknown;
      };
    }
  | { kind: "interrupt"; message: string };

const EMPTY_AGENTS: unknown[] = [];
const THREAD_LIST_PERFORMANCE = getMobileListPerformanceContract(
  process.env.EXPO_OS === "ios" ? "ios" : "android",
  "thread",
);

function normalizeAgents(agents: unknown[]): Array<{
  sessionId?: string;
  nickname?: string | null;
  role?: string | null;
  executionState?: string | null;
}> {
  return agents
    .map((entry) => {
      if (!entry || typeof entry !== "object") return null;
      const record = entry as Record<string, unknown>;
      return {
        sessionId:
          typeof record.sessionId === "string"
            ? record.sessionId
            : typeof record.agentId === "string"
              ? record.agentId
              : undefined,
        nickname: typeof record.nickname === "string" ? record.nickname : null,
        role: typeof record.role === "string" ? record.role : null,
        executionState: typeof record.executionState === "string" ? record.executionState : null,
      };
    })
    .filter((entry): entry is NonNullable<typeof entry> => entry !== null);
}

function describeError(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message.trim()) {
    return error.message;
  }
  return fallback;
}

function reconcileActiveTurn(
  threadId: string,
  turns: Array<{ id: string; status: string }> | undefined,
): void {
  const latestTurn = turns?.at(-1);
  const store = useThreadStore.getState();
  if (!latestTurn) return;
  if (latestTurn.status === "inProgress") {
    if (store.getActiveTurnStartedAt(threadId) === null) {
      store.markTurnStarted(threadId, new Date().toISOString());
    }
    return;
  }
  store.expirePendingRequestsForTurn?.(threadId, latestTurn.id);
  store.markTurnCompleted(threadId);
}

export default function ThreadDetailScreen() {
  const params = useLocalSearchParams<{ id?: string }>();
  const router = useRouter();
  const threadId = typeof params.id === "string" ? params.id : "";
  const theme = useAppTheme();
  const insets = useSafeAreaInsets();
  const reducedMotionEnabled = useReducedMotionEnabled();
  const thread = useThreadStore((state) => state.getThread(threadId));
  const pendingRequest = useThreadStore((state) => state.getPendingRequest(threadId));
  const snapshotAgents = useThreadStore(
    (state) => state.snapshots?.[threadId]?.agents ?? EMPTY_AGENTS,
  );
  const snapshotProvider = useThreadStore((state) => state.snapshots?.[threadId]?.provider ?? null);
  const snapshotModel = useThreadStore((state) => state.snapshots?.[threadId]?.model ?? null);
  const defaultProvider = useWorkspaceStore(
    (state) => state.controlSnapshot?.config?.provider ?? null,
  );
  const defaultModel = useWorkspaceStore((state) => state.controlSnapshot?.config?.model ?? null);
  const activeWorkspaceCwd = useWorkspaceStore((state) => state.activeWorkspaceCwd);
  const providerCatalog = useProviderStore((state) => state.catalog);
  const providerStatuses = useProviderStore((state) => state.statusByProvider);
  const selectedProviderId = snapshotProvider ?? defaultProvider;
  const selectedProviderStatus = selectedProviderId
    ? (providerStatuses[selectedProviderId] ?? null)
    : null;
  const normalizedAgents = useMemo(() => normalizeAgents(snapshotAgents), [snapshotAgents]);
  const showDebugMessages = useDisplayPreferencesStore((state) => state.showDebugMessages);
  const activeTurnStartedAt = useThreadStore((state) => state.getActiveTurnStartedAt(threadId));
  const feedMutation = useThreadStore(
    (state) => state.lastFeedMutationByThread?.[threadId] ?? null,
  );
  const setComposerDraft = useThreadStore((state) => state.setComposerDraft);
  const promoteDraftThread = useThreadStore((state) => state.promoteDraftThread);
  const beginComposerSubmission = useThreadStore((state) => state.beginComposerSubmission);
  const retryComposerSubmission = useThreadStore((state) => state.retryComposerSubmission);
  const failComposerSubmission = useThreadStore((state) => state.failComposerSubmission);
  const cancelComposerSubmission = useThreadStore((state) => state.cancelComposerSubmission);
  const acceptComposerSubmission = useThreadStore((state) => state.acceptComposerSubmission);
  const appendOptimisticUserMessage = useThreadStore((state) => state.appendOptimisticUserMessage);
  const removeOptimisticUserMessage = useThreadStore((state) => state.removeOptimisticUserMessage);
  const interruptThread = useThreadStore((state) => state.interruptThread);
  const [askDraft, setAskDraft] = useState("");
  const [respondingRequestFingerprint, setRespondingRequestFingerprint] = useState<string | null>(
    null,
  );
  const [actionError, setActionError] = useState<ThreadActionError | null>(null);
  const [isStopping, setIsStopping] = useState(false);
  const [scrollState, setScrollState] = useState(initialThreadScrollState);
  const scrollStateRef = useRef(scrollState);
  const listRef = useRef<FlatList<ThreadDetailListItem>>(null);
  const previousRowsRef = useRef<ThreadRowRevision[]>([]);
  const userGestureActiveRef = useRef(false);
  const programmaticScrollGuardRef = useRef(initialThreadProgrammaticScrollGuard());
  const scrollMetricsRef = useRef<ThreadScrollMetrics>({
    contentHeight: null,
    offsetY: 0,
    viewportHeight: null,
  });
  const forceFollowNextRowsRef: { current: boolean } = useRef<boolean>(false);
  const previousFeedMutationRevisionRef = useRef<number | null>(null);
  const scrollThreadIdRef = useRef(threadId);
  const threadScopeRef = useRef({ threadId, version: 0 });
  if (threadScopeRef.current.threadId !== threadId) {
    threadScopeRef.current = { threadId, version: threadScopeRef.current.version + 1 };
  }
  const promotedThreadRef = useRef<{ from: string; to: string } | null>(null);
  const mountedRef: { current: boolean } = useRef<boolean>(true);
  const loadRequestIdRef = useRef(0);
  const submissionAttemptRef = useRef(0);
  const respondingRequestFingerprintRef = useRef<string | null>(null);
  const stoppingRef: { current: boolean } = useRef<boolean>(false);
  const runtimeClient = getActiveCoworkJsonRpcClient();
  const visibleActionError: ThreadActionError | null =
    actionError ??
    (thread?.composerSubmission?.status === "failed"
      ? {
          kind: "send",
          message: thread.composerSubmission.error ?? "Failed to send message.",
        }
      : null);

  const isDraftThread = threadId.startsWith("draft-");
  const turnActive = activeTurnStartedAt !== null;
  const isSubmitting = thread?.composerSubmission?.status === "submitting";

  const connectionState = usePairingStore((state) => state.connectionState);
  const isConnected =
    connectionState.status === "connected" && connectionState.transportMode === "native";
  const isOffline = !isConnected;
  const [isLoadingThread, setIsLoadingThread] = useState(() =>
    Boolean(threadId && !isDraftThread && !thread),
  );
  const capability = useMemo(
    () =>
      resolveComposerCapabilityAvailability({
        connected: isConnected,
        providerId: snapshotProvider ?? defaultProvider,
        modelId: snapshotModel ?? defaultModel,
        catalog: providerCatalog,
        providerStatus: selectedProviderStatus,
        attachmentPickerAvailable: false,
      }),
    [
      defaultModel,
      defaultProvider,
      isConnected,
      providerCatalog,
      selectedProviderStatus,
      snapshotModel,
      snapshotProvider,
    ],
  );
  useAccessibilityAnnouncement(thread ? `Opened chat ${thread.title}` : null);
  useAccessibilityAnnouncement(
    visibleActionError?.message ??
      (pendingRequest?.kind === "approval"
        ? "Approval needed"
        : pendingRequest?.kind === "ask"
          ? "Cowork needs your response"
          : isStopping
            ? "Stopping turn"
            : null),
  );

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    const previousThreadId = scrollThreadIdRef.current;
    if (previousThreadId === threadId) {
      return;
    }
    const isDraftPromotion =
      promotedThreadRef.current?.from === previousThreadId &&
      promotedThreadRef.current.to === threadId;
    promotedThreadRef.current = null;
    const initialState = initialThreadScrollState();
    scrollThreadIdRef.current = threadId;
    scrollStateRef.current = initialState;
    previousRowsRef.current = [];
    userGestureActiveRef.current = false;
    programmaticScrollGuardRef.current = initialThreadProgrammaticScrollGuard();
    scrollMetricsRef.current = {
      contentHeight: null,
      offsetY: 0,
      viewportHeight: null,
    };
    forceFollowNextRowsRef.current = false;
    previousFeedMutationRevisionRef.current = null;
    setScrollState(initialState);
    if (!isDraftPromotion) {
      setAskDraft("");
      setActionError(null);
      stoppingRef.current = false;
      setIsStopping(false);
      respondingRequestFingerprintRef.current = null;
      setRespondingRequestFingerprint(null);
    }
  }, [threadId]);

  const loadThreadFeed = useCallback(async () => {
    const requestId = ++loadRequestIdRef.current;
    if (!threadId || isDraftThread || !isConnected || !runtimeClient) {
      setIsLoadingThread(false);
      return;
    }
    setIsLoadingThread(true);
    try {
      const lastEventSeq = useThreadStore.getState().snapshots?.[threadId]?.lastEventSeq;
      await runtimeClient.resumeThread(threadId, {
        ...(lastEventSeq !== undefined ? { afterSeq: lastEventSeq } : {}),
      });
      if (requestId !== loadRequestIdRef.current) return;
      const reread = await runtimeClient.readThread(threadId, { includeTurns: true });
      if (requestId !== loadRequestIdRef.current) return;
      if (reread.coworkSnapshot) {
        useThreadStore.getState().hydrate(reread.coworkSnapshot);
      }
      reconcileActiveTurn(threadId, reread.thread.turns);
      setActionError((current) => (current?.kind === "load" ? null : current));
    } catch (error) {
      if (requestId !== loadRequestIdRef.current) return;
      setActionError({
        kind: "load",
        message: describeError(error, "Failed to load this conversation."),
      });
    } finally {
      if (requestId === loadRequestIdRef.current) {
        setIsLoadingThread(false);
      }
    }
  }, [threadId, isConnected, runtimeClient, isDraftThread]);

  useEffect(() => {
    void loadThreadFeed();
    return () => {
      loadRequestIdRef.current += 1;
    };
  }, [loadThreadFeed]);

  useEffect(() => {
    if (
      respondingRequestFingerprintRef.current !== null &&
      respondingRequestFingerprintRef.current !== pendingRequest?.requestFingerprint
    ) {
      respondingRequestFingerprintRef.current = null;
      setRespondingRequestFingerprint(null);
    }
  }, [pendingRequest?.requestFingerprint]);

  const showStop = turnActive || isSubmitting || (isConnected && pendingRequest !== null);
  useEffect(() => {
    if (showStop) return;
    stoppingRef.current = false;
    setIsStopping(false);
  }, [showStop]);

  const renderItems = useMemo(
    () => buildChatRenderItems(filterFeedForDisplay(thread?.feed ?? [], showDebugMessages)),
    [thread?.feed, showDebugMessages],
  );
  const retryableActivityGroupId = useMemo(
    () => latestRetryableActivityGroupId(renderItems),
    [renderItems],
  );

  const liveActivityGroupId = useMemo(() => {
    if (!activeTurnStartedAt) return null;
    for (let index = renderItems.length - 1; index >= 0; index -= 1) {
      const entry = renderItems[index];
      if (entry?.kind === "activity-group") {
        return entry.id;
      }
    }
    return null;
  }, [activeTurnStartedAt, renderItems]);
  const streamingMessageId = useMemo(
    () => (turnActive ? streamingAssistantMessageId(renderItems) : null),
    [renderItems, turnActive],
  );

  const listData = useMemo(
    () => buildThreadDetailList(renderItems, isConnected ? pendingRequest : null),
    [isConnected, pendingRequest, renderItems],
  );
  const rowRevisions = useMemo<ThreadRowRevision[]>(
    () => listData.map(({ key, revision }) => ({ key, revision })),
    [listData],
  );

  const applyScrollEvent = useCallback((event: ThreadScrollEvent) => {
    const currentScrollState = scrollStateRef.current;
    const nextScrollState = reduceThreadScrollState(currentScrollState, event);
    if (nextScrollState === currentScrollState) {
      return nextScrollState;
    }
    scrollStateRef.current = nextScrollState;
    setScrollState(nextScrollState);
    return nextScrollState;
  }, []);

  const beginProgrammaticScrollToEnd = useCallback((animated: boolean) => {
    programmaticScrollGuardRef.current = beginThreadProgrammaticScroll(animated);
    listRef.current?.scrollToEnd({ animated });
  }, []);

  const observeScrollDistance = useCallback(
    (distanceFromBottom: number) => {
      applyScrollEvent({
        type: "position-observed",
        distanceFromBottom,
      });

      const guard = programmaticScrollGuardRef.current;
      if (shouldApplyThreadUserScroll(guard, userGestureActiveRef.current)) {
        applyScrollEvent({
          type: "user-scroll",
          distanceFromBottom,
        });
      }
      if (shouldFinishInstantThreadScroll(guard, distanceFromBottom)) {
        programmaticScrollGuardRef.current = finishThreadProgrammaticScroll();
      }
    },
    [applyScrollEvent],
  );

  const observeCurrentMetrics = useCallback(
    (establishUnmeasuredTail: boolean) => {
      const metrics = scrollMetricsRef.current;
      if (listData.length === 0) {
        return;
      }
      const distanceFromBottom = measuredThreadDistanceFromBottom(metrics);
      if (distanceFromBottom === null) {
        return;
      }
      const shouldEstablishTail =
        establishUnmeasuredTail &&
        scrollStateRef.current.position === "unmeasured" &&
        scrollStateRef.current.followTailIntent &&
        distanceFromBottom > THREAD_NEAR_TAIL_THRESHOLD_PX;
      observeScrollDistance(distanceFromBottom);
      if (shouldEstablishTail) {
        beginProgrammaticScrollToEnd(false);
      }
    },
    [beginProgrammaticScrollToEnd, listData.length, observeScrollDistance],
  );

  useEffect(() => {
    const previousRows = previousRowsRef.current;
    previousRowsRef.current = rowRevisions;
    if (previousRows.length === 0) {
      return;
    }
    const changedKeys = changedThreadRows(previousRows, rowRevisions);
    if (changedKeys.length === 0) {
      return;
    }
    const hasNewFeedMutation =
      feedMutation !== null && feedMutation.revision !== previousFeedMutationRevisionRef.current;
    previousFeedMutationRevisionRef.current = feedMutation?.revision ?? null;

    const currentScrollState = scrollStateRef.current;
    applyScrollEvent({
      type: "rows-changed",
      changedKeys,
    });

    const forceFollow = forceFollowNextRowsRef.current;
    forceFollowNextRowsRef.current = false;
    const isStreamingMutation =
      feedMutation?.kind === "started" ||
      feedMutation?.kind === "delta" ||
      feedMutation?.kind === "local";
    if (
      forceFollow ||
      shouldFollowChangedRows(
        currentScrollState,
        changedKeys,
        turnActive && hasNewFeedMutation && isStreamingMutation,
      )
    ) {
      beginProgrammaticScrollToEnd(false);
    }
  }, [applyScrollEvent, beginProgrammaticScrollToEnd, feedMutation, rowRevisions, turnActive]);

  const handleScroll = useCallback(
    (event: NativeSyntheticEvent<NativeScrollEvent>) => {
      const { contentOffset, contentSize, layoutMeasurement } = event.nativeEvent;
      scrollMetricsRef.current = {
        contentHeight: contentSize.height,
        offsetY: contentOffset.y,
        viewportHeight: layoutMeasurement.height,
      };
      const distanceFromBottom = Math.max(
        0,
        contentSize.height - layoutMeasurement.height - contentOffset.y,
      );
      observeScrollDistance(distanceFromBottom);
    },
    [observeScrollDistance],
  );

  const scrollToLatest = useCallback(
    (animated = !reducedMotionEnabled) => {
      applyScrollEvent({ type: "jump" });
      beginProgrammaticScrollToEnd(animated);
    },
    [applyScrollEvent, beginProgrammaticScrollToEnd, reducedMotionEnabled],
  );

  const handleContentSizeChange = useCallback(
    (_width: number, height: number) => {
      scrollMetricsRef.current.contentHeight = height;
      observeCurrentMetrics(true);
    },
    [observeCurrentMetrics],
  );

  const handleListLayout = useCallback(
    (event: LayoutChangeEvent) => {
      scrollMetricsRef.current.viewportHeight = event.nativeEvent.layout.height;
      observeCurrentMetrics(true);
    },
    [observeCurrentMetrics],
  );

  if (!thread) {
    if (isLoadingThread) {
      return (
        <Screen scroll contentStyle={{ justifyContent: "center" }}>
          <Text selectable style={{ color: theme.text, fontSize: 22, fontWeight: "700" }}>
            Loading chat
          </Text>
          <Text selectable style={{ color: theme.textSecondary, fontSize: 15, lineHeight: 22 }}>
            Restoring this conversation from your desktop.
          </Text>
        </Screen>
      );
    }
    if (actionError?.kind === "load") {
      return (
        <Screen scroll contentStyle={{ justifyContent: "center" }}>
          <Text selectable style={{ color: theme.text, fontSize: 22, fontWeight: "700" }}>
            Couldn’t load chat
          </Text>
          <Text selectable style={{ color: theme.textSecondary, fontSize: 15, lineHeight: 22 }}>
            {actionError.message}
          </Text>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 10 }}>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Retry loading chat"
              onPress={() => void loadThreadFeed()}
              style={({ pressed }) => ({
                minHeight: minimumTouchTarget(),
                justifyContent: "center",
                borderRadius: 999,
                backgroundColor: pressed ? theme.primaryPressed : theme.primary,
                paddingHorizontal: 16,
                paddingVertical: 10,
              })}
            >
              <Text style={{ color: theme.primaryText, fontWeight: "600" }}>Retry</Text>
            </Pressable>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Back to chats"
              onPress={() => router.back()}
              style={({ pressed }) => ({
                minHeight: minimumTouchTarget(),
                justifyContent: "center",
                borderRadius: 999,
                borderWidth: 1,
                borderColor: theme.border,
                backgroundColor: pressed ? theme.surfaceMuted : "transparent",
                paddingHorizontal: 16,
                paddingVertical: 10,
              })}
            >
              <Text style={{ color: theme.text, fontWeight: "600" }}>Back to chats</Text>
            </Pressable>
          </View>
        </Screen>
      );
    }
    return (
      <Screen scroll contentStyle={{ justifyContent: "center" }}>
        <Text selectable style={{ color: theme.text, fontSize: 22, fontWeight: "700" }}>
          Thread not found
        </Text>
        <Text selectable style={{ color: theme.textSecondary, fontSize: 15, lineHeight: 22 }}>
          Return to the thread list and choose another conversation.
        </Text>
        <Pressable
          accessibilityRole="button"
          accessibilityLabel="Back to chats"
          onPress={() => router.back()}
          style={({ pressed }) => ({
            alignSelf: "flex-start",
            minHeight: minimumTouchTarget(),
            justifyContent: "center",
            borderRadius: 999,
            backgroundColor: pressed ? theme.primaryPressed : theme.primary,
            paddingHorizontal: 16,
            paddingVertical: 10,
          })}
        >
          <Text style={{ color: theme.primaryText, fontWeight: "600" }}>Back to chats</Text>
        </Pressable>
      </Screen>
    );
  }

  const activeThread = thread;

  function cancelPendingComposerSubmission(): boolean {
    const submission = activeThread.composerSubmission;
    if (submission?.status !== "submitting") {
      return false;
    }
    submissionAttemptRef.current += 1;
    removeOptimisticUserMessage(activeThread.id, submission.clientMessageId);
    cancelComposerSubmission(activeThread.id, submission.clientMessageId);
    setActionError((current) => (current?.kind === "send" ? null : current));
    if (runtimeClient && isConnected && !isDraftThread) {
      void runtimeClient.interruptTurn(activeThread.id).catch((error) => {
        console.warn("[thread] Could not cancel the pending composer submission.", error);
      });
    }
    return true;
  }

  async function interruptCurrentThread() {
    if (cancelPendingComposerSubmission()) return;
    if (stoppingRef.current) return;
    const targetThreadId = activeThread.id;
    const requestScope = threadScopeRef.current;
    stoppingRef.current = true;
    setIsStopping(true);
    setActionError((current) => (current?.kind === "interrupt" ? null : current));
    if (runtimeClient && !isDraftThread) {
      const client = runtimeClient;
      const sessionGen = client.transportSessionGeneration;
      const isCurrent = () =>
        mountedRef.current &&
        threadScopeRef.current === requestScope &&
        threadScopeRef.current.threadId === targetThreadId &&
        getActiveCoworkJsonRpcClient() === client &&
        client.transportSessionGeneration === sessionGen;
      try {
        await client.interruptTurn(targetThreadId);
      } catch (error) {
        if (!isCurrent()) return;
        stoppingRef.current = false;
        setIsStopping(false);
        setActionError({
          kind: "interrupt",
          message: describeError(error, "Failed to stop this turn."),
        });
        return;
      }
      if (!isCurrent()) return;
      try {
        const reread = await client.readThread(targetThreadId, { includeTurns: true });
        if (!isCurrent()) return;
        if (reread.coworkSnapshot) {
          useThreadStore.getState().hydrate(reread.coworkSnapshot);
        }
        reconcileActiveTurn(targetThreadId, reread.thread.turns);
      } catch (error) {
        if (!isCurrent()) return;
        stoppingRef.current = false;
        setIsStopping(false);
        setActionError({
          kind: "load",
          message: describeError(error, "Stop sent. Failed to refresh this conversation."),
        });
      }
      return;
    }
    interruptThread(targetThreadId);
    stoppingRef.current = false;
    setIsStopping(false);
  }

  async function answerServerRequest(identity: PendingServerRequestIdentity, result: unknown) {
    const client = getActiveCoworkJsonRpcClient();
    if (!client) {
      return false;
    }
    if (respondingRequestFingerprintRef.current === identity.requestFingerprint) {
      return true;
    }
    const targetThreadId = activeThread.id;
    const requestScope = threadScopeRef.current;
    const sessionGen = client.transportSessionGeneration;
    const isCurrent = () =>
      mountedRef.current &&
      threadScopeRef.current === requestScope &&
      threadScopeRef.current.threadId === targetThreadId &&
      getActiveCoworkJsonRpcClient() === client &&
      client.transportSessionGeneration === sessionGen;
    respondingRequestFingerprintRef.current = identity.requestFingerprint;
    setRespondingRequestFingerprint(identity.requestFingerprint);
    setActionError((current) => (current?.kind === "respond" ? null : current));
    try {
      await client.respondServerRequest(identity.requestId, result);
      return isCurrent();
    } catch (error) {
      if (isCurrent()) {
        if (respondingRequestFingerprintRef.current === identity.requestFingerprint) {
          respondingRequestFingerprintRef.current = null;
          setRespondingRequestFingerprint(null);
        }
        setActionError({
          kind: "respond",
          message: describeError(error, "Failed to send your response."),
          response: { identity, result },
        });
      }
      return false;
    }
  }

  async function sendComposerSubmission(
    submission: ComposerSubmission,
    targetThreadId: string,
    attempt: number,
  ) {
    const client = getActiveCoworkJsonRpcClient();
    const optimisticText =
      submission.text || submission.attachments.map((attachment) => attachment.filename).join(", ");
    appendOptimisticUserMessage(targetThreadId, optimisticText, submission.clientMessageId);
    setActionError((current) => (current?.kind === "send" ? null : current));
    forceFollowNextRowsRef.current = true;
    applyScrollEvent({ type: "jump" });
    try {
      if (!client) {
        throw new Error("Desktop connection is unavailable.");
      }
      await client.startTurn(
        targetThreadId,
        toComposerTurnInput(submission),
        submission.clientMessageId,
      );
      if (attempt !== submissionAttemptRef.current) {
        if (submissionAttemptRef.current === attempt + 1) {
          await client.interruptTurn(targetThreadId).catch((error) => {
            console.warn("[thread] Could not stop the stale composer turn.", error);
          });
        }
        return;
      }
      acceptComposerSubmission(targetThreadId, submission.clientMessageId);
    } catch (error) {
      if (attempt !== submissionAttemptRef.current) return;
      const message = describeError(error, "Failed to send message.");
      removeOptimisticUserMessage(targetThreadId, submission.clientMessageId);
      failComposerSubmission(targetThreadId, submission.clientMessageId, message);
      setActionError({ kind: "send", message });
    }
  }

  async function retryFailedComposerSubmission() {
    const submission = retryComposerSubmission(activeThread.id);
    if (submission) {
      await dispatchComposerSubmission(submission);
    }
  }

  async function dispatchComposerSubmission(submission: ComposerSubmission) {
    const attempt = ++submissionAttemptRef.current;
    if (!isDraftThread) {
      await sendComposerSubmission(submission, activeThread.id, attempt);
      return;
    }

    const draftThreadId = activeThread.id;
    try {
      if (!runtimeClient) {
        throw new Error("Desktop connection is unavailable.");
      }
      const started = await runtimeClient.startThread({
        ...(activeWorkspaceCwd ? { cwd: activeWorkspaceCwd } : {}),
        clientThreadId: draftThreadId,
      });
      if (attempt !== submissionAttemptRef.current) return;
      promoteDraftThread(draftThreadId, started.thread);
      const pendingSend = sendComposerSubmission(submission, started.thread.id, attempt);
      promotedThreadRef.current = { from: draftThreadId, to: started.thread.id };
      router.replace(`/thread/${started.thread.id}` as const);
      await pendingSend;
    } catch (error) {
      if (attempt !== submissionAttemptRef.current) return;
      const message = describeError(error, "Failed to start this conversation.");
      failComposerSubmission(draftThreadId, submission.clientMessageId, message);
      setActionError({ kind: "send", message });
    }
  }

  async function handleSubmitComposer() {
    if (!isConnected || !runtimeClient || capability.model.availability === "unavailable") {
      return;
    }
    const clientMessageId = (globalThis as { crypto?: { randomUUID: () => string } }).crypto
      ?.randomUUID
      ? (globalThis as { crypto: { randomUUID: () => string } }).crypto.randomUUID()
      : `local-${Date.now()}`;
    const submission = beginComposerSubmission(activeThread.id, clientMessageId);
    if (!submission) return;

    await dispatchComposerSubmission(submission);
  }

  async function retryFailedToolCalls(toolItemIds: string[]) {
    if (
      !runtimeClient?.supportsToolRetryLineage ||
      isDraftThread ||
      turnActive ||
      toolItemIds.length === 0
    ) {
      return;
    }
    const clientMessageId = (globalThis as { crypto?: { randomUUID: () => string } }).crypto
      ?.randomUUID
      ? (globalThis as { crypto: { randomUUID: () => string } }).crypto.randomUUID()
      : `local-${Date.now()}`;
    setActionError((current) => (current?.kind === "send" ? null : current));
    try {
      await runtimeClient.startTurn(
        activeThread.id,
        HIDDEN_RETRY_TURN_PROMPT,
        clientMessageId,
        toolItemIds,
      );
    } catch (error) {
      setActionError({
        kind: "send",
        message: describeError(error, "Failed to retry tool calls."),
      });
    }
  }

  const activePendingRequest = isConnected ? pendingRequest : null;
  const composerPolicy = getComposerPolicy({
    connected: isConnected,
    hasContent: hasComposerContent(
      activeThread.composerDraft,
      activeThread.composerAttachments ?? [],
    ),
    isBusy: showStop,
    isSubmitting,
    hasFailedSubmission: activeThread.composerSubmission?.status === "failed",
  });
  const modelIsUnavailable = capability.model.availability === "unavailable";
  const sessionHelperText = isOffline
    ? isDraftThread
      ? "Your draft is saved on this phone. Reconnect to your desktop to send."
      : "Showing cached messages. Your draft is saved on this phone; reconnect to your desktop to send."
    : isDraftThread
      ? "Send to start this conversation on your desktop."
      : null;
  const composerHelperText = [sessionHelperText, describeComposerCapabilityAvailability(capability)]
    .filter((value): value is string => value !== null)
    .join(" ");

  function retryActionError(error: ThreadActionError): void {
    switch (error.kind) {
      case "load":
        void loadThreadFeed();
        return;
      case "send":
        void retryFailedComposerSubmission();
        return;
      case "respond": {
        if (
          !activePendingRequest ||
          !hasPendingServerRequestIdentity(activePendingRequest, error.response.identity)
        ) {
          setActionError({
            ...error,
            message:
              "That request is no longer pending. Review the current request before responding.",
          });
          return;
        }
        void answerServerRequest(error.response.identity, error.response.result);
        return;
      }
      case "interrupt":
        void interruptCurrentThread();
        return;
      default: {
        const exhaustive: never = error;
        throw new Error(`Unhandled thread action error: ${String(exhaustive)}`);
      }
    }
  }

  const showSessionBadge =
    isDraftThread || activePendingRequest !== null || isOffline || turnActive;

  return (
    <>
      <Stack.Screen
        options={{
          title: activeThread.title,
        }}
      />
      {showStop ? (
        <Stack.Toolbar placement="right">
          <Stack.Toolbar.Button
            icon={toolbarIcon("xmark.circle.fill")}
            accessibilityLabel={isStopping ? "Stopping turn" : "Stop turn"}
            disabled={isStopping}
            onPress={() => {
              void interruptCurrentThread();
            }}
          />
        </Stack.Toolbar>
      ) : null}
      <KeyboardAvoidingView
        style={{ flex: 1, backgroundColor: theme.background, position: "relative" }}
        behavior={
          process.env.EXPO_OS === "ios"
            ? "padding"
            : process.env.EXPO_OS === "android"
              ? "height"
              : undefined
        }
      >
        <FlatList
          accessibilityLabel={`${activeThread.title} conversation`}
          ref={listRef}
          style={{ flex: 1, backgroundColor: theme.background }}
          contentInsetAdjustmentBehavior="automatic"
          contentContainerStyle={{
            gap: 20,
            paddingHorizontal: 22,
            paddingTop: 8,
            paddingBottom: Math.max(insets.bottom + 96, 112),
          }}
          keyboardShouldPersistTaps="handled"
          data={listData}
          keyExtractor={(item) => item.key}
          initialNumToRender={THREAD_LIST_PERFORMANCE.initialNumToRender}
          maxToRenderPerBatch={THREAD_LIST_PERFORMANCE.maxToRenderPerBatch}
          updateCellsBatchingPeriod={THREAD_LIST_PERFORMANCE.updateCellsBatchingPeriod}
          windowSize={THREAD_LIST_PERFORMANCE.windowSize}
          removeClippedSubviews={THREAD_LIST_PERFORMANCE.removeClippedSubviews}
          maintainVisibleContentPosition={{ minIndexForVisible: 0 }}
          onScrollBeginDrag={(event) => {
            programmaticScrollGuardRef.current = finishThreadProgrammaticScroll();
            userGestureActiveRef.current = true;
            handleScroll(event);
          }}
          onScroll={handleScroll}
          onScrollEndDrag={(event) => {
            handleScroll(event);
            userGestureActiveRef.current = false;
          }}
          onMomentumScrollBegin={() => {
            if (isThreadProgrammaticScrollActive(programmaticScrollGuardRef.current)) {
              programmaticScrollGuardRef.current = beginThreadProgrammaticMomentum(
                programmaticScrollGuardRef.current,
              );
              userGestureActiveRef.current = false;
              return;
            }
            userGestureActiveRef.current = true;
          }}
          onMomentumScrollEnd={(event) => {
            handleScroll(event);
            programmaticScrollGuardRef.current = finishThreadProgrammaticScroll();
            userGestureActiveRef.current = false;
          }}
          scrollEventThrottle={16}
          onContentSizeChange={handleContentSizeChange}
          onLayout={handleListLayout}
          ListHeaderComponent={
            showSessionBadge || normalizedAgents.length > 0
              ? () => (
                  <View style={{ gap: 10, paddingBottom: 4 }}>
                    {normalizedAgents.length > 0 ? <SubagentBar agents={normalizedAgents} /> : null}
                    {showSessionBadge ? (
                      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
                        {isDraftThread ? <StatusPill label="local draft" tone="primary" /> : null}
                        {isOffline ? (
                          <StatusPill label="offline · draft saved" tone="warning" />
                        ) : null}
                        {turnActive && !activePendingRequest ? (
                          <StatusPill label="working" tone="primary" />
                        ) : null}
                        {activePendingRequest ? (
                          <StatusPill label="needs response" tone="warning" />
                        ) : null}
                      </View>
                    ) : null}
                  </View>
                )
              : undefined
          }
          ListEmptyComponent={() => (
            <View
              style={{
                gap: 8,
                borderRadius: 22,
                borderCurve: "continuous",
                borderWidth: 1,
                borderColor: theme.border,
                backgroundColor: theme.surface,
                padding: 16,
              }}
            >
              <Text selectable style={{ color: theme.text, fontSize: 16, fontWeight: "700" }}>
                No messages yet
              </Text>
              <Text selectable style={{ color: theme.textSecondary, fontSize: 14, lineHeight: 21 }}>
                Start the conversation below and Cowork will stream new items into this feed.
              </Text>
            </View>
          )}
          renderItem={({ item }) => {
            if (item.type === "pending") {
              const request = item.data;
              return (
                <PendingRequestCard
                  request={request}
                  responsePending={respondingRequestFingerprint === request.requestFingerprint}
                  askDraft={askDraft}
                  onChangeAskDraft={setAskDraft}
                  onAnswerOption={(answer) => {
                    void answerServerRequest(copyPendingServerRequestIdentity(request), { answer });
                  }}
                  onAnswerText={() => {
                    void answerServerRequest(copyPendingServerRequestIdentity(request), {
                      answer: askDraft || "ok",
                    }).then((sent) => {
                      if (sent) setAskDraft("");
                    });
                  }}
                  onApprove={() => {
                    return answerServerRequest(copyPendingServerRequestIdentity(request), {
                      decision: "accept",
                    });
                  }}
                  onReject={() => {
                    return answerServerRequest(copyPendingServerRequestIdentity(request), {
                      decision: "reject",
                    });
                  }}
                />
              );
            }
            return (
              <ThreadRenderItem
                renderItem={item.data}
                showDebugMessages={showDebugMessages}
                live={
                  item.data.kind === "activity-group"
                    ? item.data.id === liveActivityGroupId
                    : item.data.item.id === streamingMessageId
                }
                liveStartedAt={activeTurnStartedAt}
                revision={item.revision}
                onRetryToolCalls={
                  item.data.kind === "activity-group" && item.data.id === retryableActivityGroupId
                    ? retryFailedToolCalls
                    : undefined
                }
                retryDisabled={
                  !isConnected || turnActive || !runtimeClient?.supportsToolRetryLineage
                }
              />
            );
          }}
        />

        {!scrollState.followTail && listData.length > 0 ? (
          <View
            pointerEvents="box-none"
            style={{
              position: "absolute",
              left: 0,
              right: 0,
              bottom: Math.max(insets.bottom + 72, 88),
              alignItems: "center",
            }}
          >
            <Pressable
              accessibilityRole="button"
              accessibilityLabel={
                scrollState.unseenKeys.length > 0
                  ? `${scrollState.unseenKeys.length} new. Jump to latest messages`
                  : "Jump to latest messages"
              }
              onPress={() => scrollToLatest()}
              style={({ pressed }) => ({
                minHeight: minimumTouchTarget(),
                justifyContent: "center",
                borderRadius: 999,
                borderCurve: "continuous",
                borderWidth: 1,
                borderColor: theme.border,
                backgroundColor: pressed ? theme.surfaceMuted : theme.surface,
                paddingHorizontal: 14,
                paddingVertical: 8,
                boxShadow: "0 8px 20px rgba(0, 0, 0, 0.12)",
              })}
            >
              <Text style={{ color: theme.text, fontSize: 13, fontWeight: "600" }}>
                {scrollState.unseenKeys.length > 0
                  ? `${scrollState.unseenKeys.length} new · Jump to latest`
                  : "Jump to latest"}
              </Text>
            </Pressable>
          </View>
        ) : null}

        <View
          pointerEvents="box-none"
          style={{
            position: "absolute",
            left: 0,
            right: 0,
            bottom: 0,
            alignSelf: "stretch",
            width: "100%",
            gap: 8,
            paddingHorizontal: 16,
            paddingTop: 8,
            paddingBottom: Math.max(insets.bottom, 8),
            backgroundColor: "transparent",
          }}
        >
          {visibleActionError ? (
            <View
              testID="composer-recovery"
              accessibilityLiveRegion="assertive"
              accessibilityRole="alert"
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 10,
                borderRadius: 16,
                borderCurve: "continuous",
                borderWidth: 1,
                borderColor: theme.danger,
                backgroundColor: theme.dangerMuted,
                paddingHorizontal: 14,
                paddingVertical: 10,
              }}
            >
              <Text
                selectable
                style={{ flex: 1, color: theme.danger, fontSize: 13, lineHeight: 18 }}
              >
                {visibleActionError.message}
              </Text>
              <Pressable
                accessibilityRole="button"
                accessibilityLabel={`Retry ${visibleActionError.kind}`}
                onPress={() => {
                  retryActionError(visibleActionError);
                }}
                style={({ pressed }) => ({
                  minHeight: minimumTouchTarget(),
                  justifyContent: "center",
                  borderRadius: 999,
                  borderCurve: "continuous",
                  backgroundColor: pressed ? theme.primaryPressed : theme.primary,
                  paddingHorizontal: 14,
                  paddingVertical: 8,
                })}
              >
                <Text style={{ color: theme.primaryText, fontWeight: "600" }}>Retry</Text>
              </Pressable>
            </View>
          ) : null}
          <ComposerBar
            value={activeThread.composerDraft}
            onChangeText={(text) => setComposerDraft(activeThread.id, text)}
            onSubmit={() => {
              void handleSubmitComposer();
            }}
            onStop={() => {
              void interruptCurrentThread();
            }}
            canEdit={composerPolicy.canEdit}
            canSubmit={composerPolicy.canSubmit && !modelIsUnavailable}
            isSubmitting={isSubmitting}
            isBusy={showStop}
            isStopping={isStopping}
            helperText={composerHelperText}
            submitLabel="Send"
          />
        </View>
      </KeyboardAvoidingView>
    </>
  );
}

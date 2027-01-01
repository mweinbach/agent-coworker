import type { PropsWithChildren } from "react";
import { useEffect } from "react";
import { AppState } from "react-native";

import { CoworkJsonRpcClient } from "../features/cowork/jsonRpcClient";
import { loadAllOfflineWorkspaceCache } from "../features/cowork/offlineCache";
import {
  getOfflineCacheScope,
  type OfflineCacheScope,
  resolveOfflineCacheDesktop,
  setOfflineCacheDesktop,
} from "../features/cowork/offlineCacheStorage";
import type { CoworkThread } from "../features/cowork/protocolTypes";
import {
  buildWorkspaceLookup,
  loadBoundedRemoteThreads,
} from "../features/cowork/remoteThreadBootstrap";
import {
  invalidateWorkspaceRequests,
  setActiveCoworkJsonRpcClient,
} from "../features/cowork/runtimeClient";
import { createSessionBootstrapController } from "../features/cowork/sessionBootstrap";
import { loadThreadOfflineCache } from "../features/cowork/threadOfflineCache";
import {
  createThreadSummarySnapshot,
  flushThreadOfflineCache,
  useThreadStore,
} from "../features/cowork/threadStore";
import {
  clearWorkspaceBoundStores,
  clearWorkspaceDataStores,
  hydrateWorkspaceBoundStores,
} from "../features/cowork/workspaceBootstrap";
import { useWorkspaceStore } from "../features/cowork/workspaceStore";
import { usePairingStore } from "../features/pairing/pairingStore";
import { useDisplayPreferencesStore } from "../features/preferences/displayPreferencesStore";
import { isWorkspaceConnectionReady } from "../features/relay/connectionState";
import { createForegroundRecoveryController } from "../features/relay/foregroundRecovery";
import {
  defaultSecureTransportClient,
  type SecureTransportSnapshot,
} from "../features/relay/secureTransportClient";

export function MobileAppProvider({ children }: PropsWithChildren) {
  const bootstrapPairing = usePairingStore((state) => state.bootstrap);
  const attachPairingListeners = usePairingStore((state) => state.attachTransportListeners);
  const resetPairingListeners = usePairingStore((state) => state.resetTransportListeners);
  const seedThread = useThreadStore((state) => state.seedThread);

  useEffect(() => {
    let disposed = false;
    let cacheHydratedOwner: OfflineCacheScope | null = null;
    void useDisplayPreferencesStore.getState().hydrate();
    attachPairingListeners();
    const unsubscribeWorkspace = useWorkspaceStore.subscribe((state, previous) => {
      if (
        previous.activeWorkspaceCwd !== null &&
        state.activeWorkspaceCwd !== previous.activeWorkspaceCwd
      ) {
        clearWorkspaceDataStores();
      }
    });

    // The client is created before the coalescing hydrator below; this keeps an early notification inert.
    let scheduleRemoteHydration: () => Promise<void> = () => Promise.resolve();
    const client = new CoworkJsonRpcClient({
      clientInfo: {
        name: "cowork-mobile",
        // The Blood server hides providers added in protocol 7.55 from version 0.1.0.
        version: "0.2.0",
      },
      send: async (text) => {
        await defaultSecureTransportClient.sendPlaintext(text);
      },
      onNotification(notification) {
        if (disposed) return;
        const threadStore = useThreadStore.getState();
        switch (notification.method) {
          case "thread/started":
            threadStore.hydrate(createThreadSummarySnapshot(notification.params.thread), {
              cwd: notification.params.thread.cwd,
              preview: notification.params.thread.preview,
              workspaceByPath: buildWorkspaceLookup(useWorkspaceStore.getState().workspaces),
            });
            break;
          case "workspace/listChanged":
            void scheduleRemoteHydration();
            break;
          case "turn/started":
            threadStore.markTurnStarted(notification.params.threadId, new Date().toISOString());
            for (const item of notification.params.turn.items) {
              threadStore.appendStarted(
                notification.params.threadId,
                item,
                new Date().toISOString(),
              );
            }
            break;
          case "item/started":
            threadStore.appendStarted(
              notification.params.threadId,
              notification.params.item,
              new Date().toISOString(),
            );
            break;
          case "item/completed":
            threadStore.appendCompleted(
              notification.params.threadId,
              notification.params.item,
              new Date().toISOString(),
            );
            break;
          case "item/agentMessage/delta":
            threadStore.appendAgentDelta(
              notification.params.threadId,
              notification.params.itemId,
              notification.params.delta,
              new Date().toISOString(),
            );
            break;
          case "item/reasoning/delta":
            threadStore.appendReasoningDelta(
              notification.params.threadId,
              notification.params.itemId,
              notification.params.mode,
              notification.params.delta,
              new Date().toISOString(),
            );
            break;
          case "turn/completed":
            threadStore.expirePendingRequestsForTurn(
              notification.params.threadId,
              notification.params.turn.id,
            );
            threadStore.markTurnCompleted(notification.params.threadId);
            break;
          case "serverRequest/resolved":
            threadStore.clearPendingRequest(
              notification.params.threadId,
              notification.params.requestId,
            );
            break;
        }
      },
      onServerRequest(request) {
        if (disposed) return;
        const threadStore = useThreadStore.getState();
        if (request.method === "item/tool/requestUserInput") {
          threadStore.setPendingRequest({
            kind: "ask",
            method: request.method,
            threadId: request.params.threadId,
            turnId: request.params.turnId ?? null,
            itemId: request.params.itemId,
            requestId: request.id,
            requestFingerprint: request.params.requestId,
            question: request.params.question,
            options: request.params.options ?? [],
          });
          return;
        }
        threadStore.setPendingRequest({
          kind: "approval",
          method: request.method,
          threadId: request.params.threadId,
          turnId: request.params.turnId ?? null,
          itemId: request.params.itemId,
          requestId: request.id,
          requestFingerprint: request.params.requestId,
          command: request.params.command,
          reason: request.params.reason,
          dangerous: request.params.dangerous,
          detail: request.params.detail,
          category: request.params.category,
        });
      },
    });
    setActiveCoworkJsonRpcClient(client);

    const hydrateRemoteThreads = async () => {
      const owner = getOfflineCacheScope();
      const generation = client.transportSessionGeneration;
      const isCurrent = () =>
        !disposed &&
        owner === getOfflineCacheScope() &&
        generation === client.transportSessionGeneration;
      const workspaceStore = useWorkspaceStore.getState();
      try {
        await workspaceStore.fetchWorkspaces();
      } catch {
        // Best-effort — fall through to a single-workspace thread fetch below.
      }
      if (!isCurrent()) return;

      const workspaces = useWorkspaceStore.getState().workspaces;
      const workspaceByPath = buildWorkspaceLookup(workspaces);
      let remoteThreads: CoworkThread[] = [];

      if (workspaces.length > 0) {
        const loaded = await loadBoundedRemoteThreads(client, workspaces, {
          oneOffChatWorkspaceLimit: useThreadStore.getState().oneOffChatWorkspaceLoadLimit,
          projectThreadLimitsByWorkspaceId: useThreadStore.getState().projectThreadFetchLimits,
        });
        if (!isCurrent()) return;
        remoteThreads = loaded.threads;
        useThreadStore.getState().setProjectThreadTotals(loaded.totalsByWorkspaceId);
      } else {
        const fallback = await client.requestThreadList();
        remoteThreads = fallback.threads;
      }
      if (!isCurrent()) return;
      useThreadStore.getState().syncRemoteThreads(remoteThreads, workspaceByPath);
    };

    let remoteHydrationInFlight: Promise<void> | null = null;
    let remoteHydrationQueued = false;
    scheduleRemoteHydration = () => {
      if (disposed || cacheHydratedOwner !== getOfflineCacheScope()) return Promise.resolve();
      if (remoteHydrationInFlight) {
        remoteHydrationQueued = true;
        return remoteHydrationInFlight;
      }
      remoteHydrationInFlight = hydrateRemoteThreads()
        .catch(() => {
          // Remote invalidations are best-effort; the next notification or reconnect will retry.
        })
        .finally(() => {
          remoteHydrationInFlight = null;
          if (!disposed && remoteHydrationQueued) {
            remoteHydrationQueued = false;
            void scheduleRemoteHydration();
          }
        });
      return remoteHydrationInFlight;
    };

    const hydrateWorkspaceContext = async () => {
      try {
        await hydrateWorkspaceBoundStores();
      } catch {
        // Non-critical — workspace context is supplemental
      }
    };

    const sessionBootstrap = createSessionBootstrapController({
      client,
      clearThreads: () => {
        useThreadStore.getState().clearPendingRequestsOnDisconnect();
      },
      clearWorkspaceBoundStores: invalidateWorkspaceRequests,
      hydrateRemoteThreads,
      hydrateWorkspaceContext,
      getTransportSnapshot: () => defaultSecureTransportClient.getSnapshot(),
      isTransportReady: isWorkspaceConnectionReady,
    });

    let transportStateGeneration = 0;
    let transportStateWork = Promise.resolve();
    const handleTransportState = (snapshot: SecureTransportSnapshot) => {
      if (disposed) return;
      const generation = ++transportStateGeneration;
      if (!isWorkspaceConnectionReady(snapshot)) sessionBootstrap.handleTransportState(snapshot);
      const isCurrent = () => !disposed && generation === transportStateGeneration;
      transportStateWork = transportStateWork
        .then(async () => {
          if (!isCurrent()) return;
          const desktopId = await resolveOfflineCacheDesktop(
            snapshot.connectedMacDeviceId,
            snapshot.trustedDesktops.map((desktop) => desktop.macDeviceId),
          );
          if (!isCurrent()) return;
          if (getOfflineCacheScope().desktopId !== desktopId) {
            sessionBootstrap.resetClientSession();
            const flushing = flushThreadOfflineCache();
            clearWorkspaceBoundStores();
            useThreadStore.setState(useThreadStore.getInitialState(), true);
            setOfflineCacheDesktop(desktopId);
            cacheHydratedOwner = null;
            await flushing;
          }
          const owner = getOfflineCacheScope();
          if (cacheHydratedOwner !== owner) {
            await loadAllOfflineWorkspaceCache();
            const cachedThreads = await loadThreadOfflineCache(owner.desktopId);
            if (!isCurrent() || owner !== getOfflineCacheScope()) return;
            if (cachedThreads) useThreadStore.getState().hydrateOfflineCache(cachedThreads);
            if (useThreadStore.getState().threads.length === 0) seedThread();
            cacheHydratedOwner = owner;
          }
          if (isCurrent()) sessionBootstrap.handleTransportState(snapshot);
        })
        .catch((error: unknown) => {
          if (!isCurrent()) return;
          console.warn("[MobileAppProvider] Could not restore offline data.", error);
          if (useThreadStore.getState().threads.length === 0) seedThread();
          cacheHydratedOwner = getOfflineCacheScope();
          sessionBootstrap.handleTransportState(snapshot);
        });
    };

    const unsubscribeTransport = defaultSecureTransportClient.subscribe({
      onPlaintextMessage(text) {
        void client.handleIncoming(text);
      },
      onStateChanged(state) {
        handleTransportState(state);
      },
    });

    const foregroundRecovery = createForegroundRecoveryController({
      initialState: AppState.currentState,
      recover: async () => await defaultSecureTransportClient.recoverForegroundSession(),
    });
    const appStateSubscription = AppState.addEventListener("change", (state) => {
      if (state !== "active") void flushThreadOfflineCache();
      void foregroundRecovery.handleAppStateChange(state).catch((error: unknown) => {
        console.warn("[MobileAppProvider] Failed to recover the desktop connection.", error);
      });
    });

    void bootstrapPairing()
      .then(() => {
        handleTransportState(usePairingStore.getState().connectionState);
      })
      .catch((error: unknown) => {
        if (disposed) return;
        console.warn("[MobileAppProvider] Could not restore the desktop connection.", error);
        if (useThreadStore.getState().threads.length === 0) seedThread();
      });

    return () => {
      disposed = true;
      appStateSubscription.remove();
      foregroundRecovery.dispose();
      unsubscribeTransport();
      unsubscribeWorkspace();
      sessionBootstrap.dispose();
      sessionBootstrap.resetClientSession();
      resetPairingListeners();
      setActiveCoworkJsonRpcClient(null);
      void flushThreadOfflineCache();
    };
  }, [attachPairingListeners, bootstrapPairing, resetPairingListeners, seedThread]);

  return children;
}

import { useCallback, useMemo, useRef, useState } from "react";

import { captureWorkspaceRequest } from "./controlRpc";
import { getOfflineCacheScope } from "./offlineCacheStorage";
import {
  buildWorkspaceLookup,
  loadBoundedRemoteThreads,
  loadMoreOneOffChatWorkspaces,
  loadMoreProjectThreads,
  PROJECT_THREAD_LIMIT,
} from "./remoteThreadBootstrap";
import { getActiveCoworkJsonRpcClient } from "./runtimeClient";
import {
  buildThreadHomeViewModel,
  defaultThreadHomeUiState,
  reorderHomeSections,
} from "./threadHomeModel";
import { useThreadStore } from "./threadStore";
import { useWorkspaceStore } from "./workspaceStore";

export function useThreadHome() {
  const threads = useThreadStore((state) => state.threads);
  const workspaces = useWorkspaceStore((state) => state.workspaces);
  const sectionOrder = useThreadStore((state) => state.sectionOrder);
  const showAllChats = useThreadStore((state) => state.showAllChats);
  const expandedWorkspaceIds = useThreadStore((state) => state.expandedWorkspaceIds);
  const expandedProjectThreadLists = useThreadStore((state) => state.expandedProjectThreadLists);
  const projectThreadFetchLimits = useThreadStore((state) => state.projectThreadFetchLimits);
  const projectThreadTotals = useThreadStore((state) => state.projectThreadTotals);
  const oneOffChatWorkspaceLoadLimit = useThreadStore(
    (state) => state.oneOffChatWorkspaceLoadLimit,
  );
  const homeLoadPending = useThreadStore((state) => state.homeLoadPending);
  const syncRemoteThreads = useThreadStore((state) => state.syncRemoteThreads);
  const setSectionOrder = useThreadStore((state) => state.setSectionOrder);
  const toggleShowAllChats = useThreadStore((state) => state.toggleShowAllChats);
  const toggleWorkspaceExpanded = useThreadStore((state) => state.toggleWorkspaceExpanded);
  const toggleProjectThreadListExpanded = useThreadStore(
    (state) => state.toggleProjectThreadListExpanded,
  );
  const expandWorkspace = useThreadStore((state) => state.expandWorkspace);
  const setProjectThreadTotals = useThreadStore((state) => state.setProjectThreadTotals);
  const setProjectThreadFetchLimit = useThreadStore((state) => state.setProjectThreadFetchLimit);
  const setOneOffChatWorkspaceLoadLimit = useThreadStore(
    (state) => state.setOneOffChatWorkspaceLoadLimit,
  );
  const setHomeLoadPending = useThreadStore((state) => state.setHomeLoadPending);

  const [searchQuery, setSearchQuery] = useState("");
  const chatsRequestRef = useRef(0);
  const projectRequestsRef = useRef(new Map<string, number>());
  const refreshRequestRef = useRef(0);

  const uiState = useMemo(
    () => ({
      ...defaultThreadHomeUiState(),
      sectionOrder,
      showAllChats,
      expandedWorkspaceIds,
      expandedProjectThreadLists,
      projectThreadFetchLimits,
      projectThreadTotals,
      oneOffChatWorkspaceLoadLimit,
    }),
    [
      sectionOrder,
      showAllChats,
      expandedWorkspaceIds,
      expandedProjectThreadLists,
      projectThreadFetchLimits,
      projectThreadTotals,
      oneOffChatWorkspaceLoadLimit,
    ],
  );

  const viewModel = useMemo(
    () =>
      buildThreadHomeViewModel({
        threads,
        workspaces,
        searchQuery,
        ui: uiState,
      }),
    [threads, workspaces, searchQuery, uiState],
  );

  const loadMoreChats = useCallback(async () => {
    const client = getActiveCoworkJsonRpcClient();
    if (!client || !viewModel.canLoadMoreChatsFromServer) {
      if (viewModel.hiddenChatCount > 0) {
        toggleShowAllChats();
      }
      return;
    }

    if (viewModel.hiddenChatCount > 0) {
      toggleShowAllChats();
      return;
    }

    const isCurrent = captureWorkspaceRequest(client);
    const requestId = ++chatsRequestRef.current;
    const isLatest = () => isCurrent() && chatsRequestRef.current === requestId;
    setHomeLoadPending({ chats: true });
    try {
      const result = await loadMoreOneOffChatWorkspaces(
        client,
        workspaces,
        oneOffChatWorkspaceLoadLimit,
      );
      if (!isLatest()) {
        return;
      }
      setOneOffChatWorkspaceLoadLimit(result.nextLimit);
      syncRemoteThreads(result.threads, buildWorkspaceLookup(workspaces));
      setProjectThreadTotals(result.totalsByWorkspaceId);
      if (!viewModel.showAllChats) {
        toggleShowAllChats();
      }
    } catch (error) {
      if (!isLatest()) {
        return;
      }
      throw error;
    } finally {
      if (isLatest()) {
        setHomeLoadPending({ chats: false });
      }
    }
  }, [
    oneOffChatWorkspaceLoadLimit,
    setHomeLoadPending,
    setOneOffChatWorkspaceLoadLimit,
    setProjectThreadTotals,
    syncRemoteThreads,
    toggleShowAllChats,
    viewModel.canLoadMoreChatsFromServer,
    viewModel.hiddenChatCount,
    viewModel.showAllChats,
    workspaces,
  ]);

  const loadMoreProject = useCallback(
    async (workspaceId: string) => {
      const group = viewModel.projects.find((entry) => entry.workspace.id === workspaceId);
      if (!group) {
        return;
      }

      if (group.hiddenLoadedCount > 0) {
        toggleProjectThreadListExpanded(workspaceId);
        return;
      }

      if (!group.canLoadMoreFromServer) {
        return;
      }

      const client = getActiveCoworkJsonRpcClient();
      if (!client) {
        return;
      }

      const currentLimit = projectThreadFetchLimits[workspaceId] ?? PROJECT_THREAD_LIMIT;
      const isCurrent = captureWorkspaceRequest(client);
      const requestId = (projectRequestsRef.current.get(workspaceId) ?? 0) + 1;
      projectRequestsRef.current.set(workspaceId, requestId);
      const isLatest = () =>
        isCurrent() && projectRequestsRef.current.get(workspaceId) === requestId;
      setHomeLoadPending({ projectWorkspaceId: workspaceId, projectPending: true });
      try {
        const result = await loadMoreProjectThreads(client, group.workspace, currentLimit);
        if (!isLatest()) {
          return;
        }
        setProjectThreadFetchLimit(workspaceId, result.nextLimit);
        setProjectThreadTotals({ [workspaceId]: result.total });
        syncRemoteThreads(result.threads, buildWorkspaceLookup(workspaces));
        if (!group.showAllThreads) {
          toggleProjectThreadListExpanded(workspaceId);
        }
      } catch (error) {
        if (!isLatest()) {
          return;
        }
        throw error;
      } finally {
        if (isLatest()) {
          setHomeLoadPending({ projectWorkspaceId: workspaceId, projectPending: false });
        }
      }
    },
    [
      projectThreadFetchLimits,
      setHomeLoadPending,
      setProjectThreadFetchLimit,
      setProjectThreadTotals,
      syncRemoteThreads,
      toggleProjectThreadListExpanded,
      viewModel.projects,
      workspaces,
    ],
  );

  const refreshHome = useCallback(async () => {
    const client = getActiveCoworkJsonRpcClient();
    if (!client) {
      throw new Error("Couldn't reach Cowork. Check that your desktop is online.");
    }
    const owner = getOfflineCacheScope();
    const sessionGeneration = client.transportSessionGeneration;
    const requestId = ++refreshRequestRef.current;
    const isSameDesktopSession = () =>
      getOfflineCacheScope() === owner &&
      getActiveCoworkJsonRpcClient() === client &&
      client.transportSessionGeneration === sessionGeneration &&
      refreshRequestRef.current === requestId;
    let isCurrent = isSameDesktopSession;
    const isLatest = () => isCurrent() && refreshRequestRef.current === requestId;
    const workspaceStore = useWorkspaceStore.getState();
    try {
      await workspaceStore.fetchWorkspaces();
      if (!isLatest()) {
        return;
      }
      isCurrent = captureWorkspaceRequest(client);
      const wsError = useWorkspaceStore.getState().error;
      if (wsError) {
        throw new Error(wsError);
      }
      const freshWorkspaces = useWorkspaceStore.getState().workspaces;
      if (freshWorkspaces.length === 0) {
        return;
      }
      const loaded = await loadBoundedRemoteThreads(client, freshWorkspaces, {
        oneOffChatWorkspaceLimit: oneOffChatWorkspaceLoadLimit,
        projectThreadLimitsByWorkspaceId: projectThreadFetchLimits,
      });
      if (!isLatest()) {
        return;
      }
      syncRemoteThreads(loaded.threads, buildWorkspaceLookup(freshWorkspaces));
      setProjectThreadTotals(loaded.totalsByWorkspaceId);
    } catch (error) {
      if (!isLatest()) {
        return;
      }
      throw error;
    }
  }, [
    oneOffChatWorkspaceLoadLimit,
    projectThreadFetchLimits,
    setProjectThreadTotals,
    syncRemoteThreads,
  ]);

  const reorderSections = useCallback(
    (sourceIndex: number, destination: number) => {
      setSectionOrder(reorderHomeSections(sectionOrder, sourceIndex, destination));
    },
    [sectionOrder, setSectionOrder],
  );

  return {
    viewModel,
    searchQuery,
    setSearchQuery,
    homeLoadPending,
    reorderSections,
    toggleWorkspaceExpanded,
    expandWorkspace,
    loadMoreChats,
    loadMoreProject,
    refreshHome,
    toggleShowAllChats,
    toggleProjectThreadListExpanded,
  };
}

import type {
  ProviderAuthMethod,
  ProviderCatalogEntry,
  ProviderStatusEntry,
} from "@/cowork-shared/jsonrpcControlSchemas";
import { create } from "../../lib/createStore";
import { callParsedControlMethod, isStaleWorkspaceRequestError } from "./controlRpc";
import { saveToOfflineCache } from "./offlineCacheStorage";
import { getActiveCoworkJsonRpcClient } from "./runtimeClient";
import { useWorkspaceStore } from "./workspaceStore";

type ProviderStoreState = {
  catalog: ProviderCatalogEntry[];
  authMethodsByProvider: Record<string, ProviderAuthMethod[]>;
  statusByProvider: Record<string, ProviderStatusEntry>;
  loading: boolean;
  error: string | null;
  lastAuthChallenge: {
    provider: string;
    methodId: string;
    instructions: string;
    url?: string;
  } | null;
  lastAuthResult: { provider: string; methodId: string; ok: boolean; message: string } | null;

  fetchCatalog(opts?: { refresh?: boolean }): Promise<void>;
  fetchAuthMethods(): Promise<void>;
  fetchStatus(): Promise<void>;
  refresh(): Promise<void>;
  selectDefaultModel(provider: ProviderCatalogEntry["id"], model: string): Promise<void>;
  setApiKey(provider: string, methodId: string, apiKey: string): Promise<boolean>;
  setConfig(provider: string, methodId: string, values: Record<string, string>): Promise<boolean>;
  copyApiKey(provider: string, sourceProvider: string): Promise<void>;
  authorize(provider: ProviderCatalogEntry["id"], methodId: string): Promise<void>;
  logout(provider: ProviderCatalogEntry["id"]): Promise<void>;
  callback(provider: ProviderCatalogEntry["id"], methodId: string, code?: string): Promise<boolean>;
  clear(): void;
};

function getClientAndCwd() {
  const client = getActiveCoworkJsonRpcClient();
  if (!client) throw new Error("No active JSON-RPC client.");
  const cwd = useWorkspaceStore.getState().activeWorkspaceCwd;
  if (!cwd) throw new Error("No active workspace.");
  return { client, cwd };
}

function toStatusByProvider(statuses: ProviderStatusEntry[]): Record<string, ProviderStatusEntry> {
  return Object.fromEntries(statuses.map((status) => [status.provider, status]));
}

export const useProviderStore = create<ProviderStoreState>((set, get) => ({
  catalog: [],
  authMethodsByProvider: {},
  statusByProvider: {},
  loading: false,
  error: null,
  lastAuthChallenge: null,
  lastAuthResult: null,

  async fetchCatalog(opts: { refresh?: boolean } = {}) {
    set({ loading: true, error: null });
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/catalog/read", {
        cwd,
        ...(opts.refresh ? { refresh: true } : {}),
      });
      set({ catalog: result.event.all, loading: false });
      void saveToOfflineCache("providerCatalog", result.event.all);
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return;
      set({ loading: false, error: error instanceof Error ? error.message : String(error) });
    }
  },

  async fetchAuthMethods() {
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/authMethods/read", {
        cwd,
      });
      set({ authMethodsByProvider: result.event.methods });
      void saveToOfflineCache("providerAuthMethods", result.event.methods);
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return;
      set({ error: error instanceof Error ? error.message : String(error) });
    }
  },

  async fetchStatus() {
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/status/refresh", {
        cwd,
      });
      const statusByProvider = toStatusByProvider(result.event.providers);
      set({ statusByProvider });
      void saveToOfflineCache("providerStatus", statusByProvider);
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return;
      set({ error: error instanceof Error ? error.message : String(error) });
    }
  },

  async refresh() {
    set({ loading: true, error: null });
    try {
      await Promise.all([
        get().fetchCatalog({ refresh: true }),
        get().fetchAuthMethods(),
        get().fetchStatus(),
      ]);
      set({ loading: false });
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return;
      set({ loading: false, error: error instanceof Error ? error.message : String(error) });
    }
  },

  async selectDefaultModel(provider: ProviderCatalogEntry["id"], model: string) {
    const nextModel = model.trim();
    if (!nextModel) {
      set({ error: "Model is required." });
      return;
    }
    set({ loading: true, error: null });
    try {
      const { client, cwd } = getClientAndCwd();
      await callParsedControlMethod(client, "cowork/session/defaults/apply", {
        cwd,
        provider,
        model: nextModel,
      });
      await useWorkspaceStore.getState().fetchControlState();
      set({ loading: false });
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return;
      set({ loading: false, error: error instanceof Error ? error.message : String(error) });
    }
  },

  async setApiKey(provider: string, methodId: string, apiKey: string) {
    set({ error: null });
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/auth/setApiKey", {
        cwd,
        provider: provider as ProviderCatalogEntry["id"],
        methodId,
        apiKey,
      });
      set({
        lastAuthChallenge: result.event.ok ? null : get().lastAuthChallenge,
        lastAuthResult: {
          provider: result.event.provider,
          methodId: result.event.methodId,
          ok: result.event.ok,
          message: result.event.message,
        },
        error: result.event.ok ? null : result.event.message,
      });
      if (!result.event.ok) {
        return false;
      }
      await get().refresh();
      return true;
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return false;
      set({ error: error instanceof Error ? error.message : String(error) });
      return false;
    }
  },

  async setConfig(provider: string, methodId: string, values: Record<string, string>) {
    set({ error: null });
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/auth/setConfig", {
        cwd,
        provider: provider as ProviderCatalogEntry["id"],
        methodId,
        values,
      });
      set({
        lastAuthChallenge: result.event.ok ? null : get().lastAuthChallenge,
        lastAuthResult: {
          provider: result.event.provider,
          methodId: result.event.methodId,
          ok: result.event.ok,
          message: result.event.message,
        },
        error: result.event.ok ? null : result.event.message,
      });
      if (!result.event.ok) {
        return false;
      }
      await get().refresh();
      return true;
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return false;
      set({ error: error instanceof Error ? error.message : String(error) });
      return false;
    }
  },

  async copyApiKey(provider: string, sourceProvider: string) {
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/auth/copyApiKey", {
        cwd,
        provider: provider as ProviderCatalogEntry["id"],
        sourceProvider: sourceProvider as ProviderCatalogEntry["id"],
      });
      set({
        lastAuthChallenge: null,
        lastAuthResult: {
          provider: result.event.provider,
          methodId: result.event.methodId,
          ok: result.event.ok,
          message: result.event.message,
        },
      });
      await get().refresh();
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return;
      set({ error: error instanceof Error ? error.message : String(error) });
    }
  },

  async authorize(provider: ProviderCatalogEntry["id"], methodId: string) {
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/auth/authorize", {
        cwd,
        provider,
        methodId,
      });
      if (result.event.type === "provider_auth_challenge") {
        set({
          lastAuthChallenge: {
            provider: result.event.provider,
            methodId: result.event.methodId,
            instructions: result.event.challenge.instructions,
            url: result.event.challenge.url,
          },
          lastAuthResult: null,
        });
        return;
      }
      set({
        lastAuthChallenge: null,
        lastAuthResult: {
          provider: result.event.provider,
          methodId: result.event.methodId,
          ok: result.event.ok,
          message: result.event.message,
        },
      });
      await get().refresh();
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return;
      set({ error: error instanceof Error ? error.message : String(error) });
    }
  },

  async logout(provider: ProviderCatalogEntry["id"]) {
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/auth/logout", {
        cwd,
        provider,
      });
      set({
        lastAuthChallenge: null,
        lastAuthResult: {
          provider: result.event.provider,
          methodId: result.event.methodId,
          ok: result.event.ok,
          message: result.event.message,
        },
      });
      await get().refresh();
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return;
      set({ error: error instanceof Error ? error.message : String(error) });
    }
  },

  async callback(provider: ProviderCatalogEntry["id"], methodId: string, code?: string) {
    set({ error: null });
    try {
      const { client, cwd } = getClientAndCwd();
      const result = await callParsedControlMethod(client, "cowork/provider/auth/callback", {
        cwd,
        provider,
        methodId,
        ...(code ? { code } : {}),
      });
      set({
        lastAuthChallenge: result.event.ok ? null : get().lastAuthChallenge,
        lastAuthResult: {
          provider: result.event.provider,
          methodId: result.event.methodId,
          ok: result.event.ok,
          message: result.event.message,
        },
        error: result.event.ok ? null : result.event.message,
      });
      if (!result.event.ok) {
        return false;
      }
      await get().refresh();
      return true;
    } catch (error) {
      if (isStaleWorkspaceRequestError(error)) return false;
      set({ error: error instanceof Error ? error.message : String(error) });
      return false;
    }
  },

  clear() {
    set({
      catalog: [],
      authMethodsByProvider: {},
      statusByProvider: {},
      loading: false,
      error: null,
      lastAuthChallenge: null,
      lastAuthResult: null,
    });
  },
}));

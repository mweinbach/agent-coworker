import { create } from "../../lib/createStore";
import { clearLegacyOfflineCache } from "../cowork/offlineCacheStorage";
import { flushThreadOfflineCache, forgetDesktopOfflineCache } from "../cowork/threadStore";
import type { RelayTrustedDesktop } from "../relay/relayTypes";
import {
  defaultSecureTransportClient,
  type SecureTransportSnapshot,
} from "../relay/secureTransportClient";
import type { PairingQrPayload } from "./pairingTypes";

export type PairingStoreState = {
  trustedMacs: RelayTrustedDesktop[];
  connectionState: SecureTransportSnapshot;
  listenerCleanup: Array<() => void>;
  bootstrap(): Promise<void>;
  syncTrustedMacs(trustedMacs: RelayTrustedDesktop[]): void;
  setConnectionState(connectionState: SecureTransportSnapshot): void;
  attachTransportListeners(): void;
  resetTransportListeners(): void;
  connectWithQr(payload: PairingQrPayload): Promise<void>;
  reconnectTrusted(macDeviceId: string): Promise<void>;
  disconnect(): Promise<void>;
  forgetTrustedMac(macDeviceId: string): Promise<void>;
};

const INITIAL_CONNECTION_STATE: SecureTransportSnapshot = {
  status: "idle",
  transportMode: "native",
  connectedMacDeviceId: null,
  relayUrl: null,
  sessionId: null,
  trustedDesktops: [],
  lastError: null,
};

let pairingOperation = 0;
const desktopOperationById = new Map<string, number>();

function startDesktopOperation(macDeviceId: string): number {
  const operation = ++pairingOperation;
  desktopOperationById.set(macDeviceId, operation);
  return operation;
}

function finishDesktopOperation(macDeviceId: string, operation: number): void {
  if (desktopOperationById.get(macDeviceId) === operation) {
    desktopOperationById.delete(macDeviceId);
  }
}

export const usePairingStore = create<PairingStoreState>((set, get) => ({
  trustedMacs: [],
  connectionState: INITIAL_CONNECTION_STATE,
  listenerCleanup: [],
  async bootstrap() {
    const before = get().connectionState;
    const operation = pairingOperation;
    const connectionState = await defaultSecureTransportClient.getSnapshot();
    if (get().connectionState !== before || operation !== pairingOperation) return;
    set({
      trustedMacs: connectionState.trustedDesktops,
      connectionState,
    });
  },
  syncTrustedMacs(trustedMacs) {
    set({ trustedMacs });
  },
  setConnectionState(connectionState) {
    set({ connectionState });
  },
  attachTransportListeners() {
    get().resetTransportListeners();

    const unsubscribe = defaultSecureTransportClient.subscribe({
      onStateChanged: (connectionState) => {
        set({
          connectionState,
          trustedMacs: connectionState.trustedDesktops,
        });
      },
    });

    set({
      listenerCleanup: [unsubscribe],
    });
  },
  resetTransportListeners() {
    for (const cleanup of get().listenerCleanup) {
      cleanup();
    }
    set({ listenerCleanup: [] });
  },
  async connectWithQr(payload) {
    const operation = startDesktopOperation(payload.identityPub);
    try {
      const connectionState = await defaultSecureTransportClient.connectFromQrPayload(payload);
      if (operation !== pairingOperation) return;
      if (get().listenerCleanup.length === 0)
        set({
          trustedMacs: connectionState.trustedDesktops,
          connectionState,
        });

      if (connectionState.status === "error") {
        throw new Error(connectionState.lastError || "Failed to pair with desktop.");
      }
    } finally {
      finishDesktopOperation(payload.identityPub, operation);
    }
  },
  async reconnectTrusted(macDeviceId) {
    const operation = startDesktopOperation(macDeviceId);
    try {
      const connectionState =
        await defaultSecureTransportClient.reconnectTrustedDesktop(macDeviceId);
      if (operation !== pairingOperation) return;
      if (get().listenerCleanup.length === 0)
        set({
          trustedMacs: connectionState.trustedDesktops,
          connectionState,
        });
    } finally {
      finishDesktopOperation(macDeviceId, operation);
    }
  },
  async disconnect() {
    const operation = ++pairingOperation;
    const connectionState = await defaultSecureTransportClient.disconnect();
    if (operation !== pairingOperation) return;
    if (get().listenerCleanup.length === 0)
      set({
        trustedMacs: connectionState.trustedDesktops,
        connectionState,
      });
  },
  async forgetTrustedMac(macDeviceId) {
    const operation = startDesktopOperation(macDeviceId);
    try {
      await flushThreadOfflineCache();
      if (desktopOperationById.get(macDeviceId) !== operation) return;
      await clearLegacyOfflineCache(macDeviceId);
      if (desktopOperationById.get(macDeviceId) !== operation) return;
      const connectionState = await defaultSecureTransportClient.forgetTrustedDesktop(macDeviceId);
      if (desktopOperationById.get(macDeviceId) !== operation) return;
      await forgetDesktopOfflineCache(macDeviceId);
      if (operation !== pairingOperation) return;
      if (get().listenerCleanup.length === 0)
        set({
          trustedMacs: connectionState.trustedDesktops,
          connectionState,
        });
    } finally {
      finishDesktopOperation(macDeviceId, operation);
    }
  },
}));

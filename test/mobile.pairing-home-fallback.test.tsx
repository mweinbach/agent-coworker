import { afterAll, beforeEach, expect, mock, test } from "bun:test";
import path from "node:path";
import { createElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";

type AlertButton = { text: string; style?: string; onPress?: () => void };

const alert = mock((_title: string, _message: string, _buttons: AlertButton[]) => {});
const forgetTrustedMac = mock(async (_macDeviceId: string) => {});
const reconnectTrusted = mock(async (_macDeviceId: string) => {});
const presses = new Map<string, () => void>();

function mockLocalModule(alias: string, relativePath: string, factory: () => unknown) {
  mock.module(alias, factory);
  const resolved = path.resolve(relativePath);
  mock.module(resolved, factory);
  mock.module(`${resolved}.ts`, factory);
  mock.module(`${resolved}.tsx`, factory);
}

const Host = ({ children }: { children?: ReactNode }) => createElement("div", null, children);
mockLocalModule("react-native", "apps/mobile/node_modules/react-native", () => ({
  Alert: { alert },
  StyleSheet: { hairlineWidth: 0.5 },
  Pressable: ({ children, accessibilityLabel, onPress }: any) => {
    presses.set(accessibilityLabel, onPress);
    return createElement("button", null, children);
  },
  ScrollView: Host,
  Switch: Host,
  Text: Host,
  View: Host,
}));
mockLocalModule("expo-router", "apps/mobile/node_modules/expo-router", () => ({
  useRouter: () => ({}),
}));
mockLocalModule(
  "@/components/pairing/pairing-welcome-card",
  "apps/mobile/src/components/pairing/pairing-welcome-card",
  () => ({ PairingWelcomeCard: () => null }),
);
mockLocalModule("@/components/ui/app-button", "apps/mobile/src/components/ui/app-button", () => ({
  AppButton: () => null,
}));
mockLocalModule(
  "@/features/accessibility/mobile-accessibility",
  "apps/mobile/src/features/accessibility/mobile-accessibility",
  () => ({
    MAX_DYNAMIC_TYPE_MULTIPLIER: 2,
    minimumTouchTarget: () => 48,
    useAccessibilityAnnouncement: () => {},
  }),
);
mockLocalModule(
  "@/features/pairing/pairingStore",
  "apps/mobile/src/features/pairing/pairingStore",
  () => ({
    usePairingStore: (select: (state: unknown) => unknown) =>
      select({
        trustedMacs: [{ macDeviceId: "mac-1", displayName: "Studio", fingerprint: "ab:cd" }],
        connectionState: { status: "idle", transportMode: "native" },
        reconnectTrusted,
        forgetTrustedMac,
      }),
  }),
);
mockLocalModule("@/theme/use-app-theme", "apps/mobile/src/theme/use-app-theme", () => ({
  useAppTheme: () => ({}),
}));

const { PairingHomeFallback } = await import(
  "../apps/mobile/src/components/pairing/pairing-home.fallback"
);

beforeEach(() => {
  presses.clear();
  alert.mockClear();
  forgetTrustedMac.mockClear();
});

afterAll(() => mock.restore());

test("deleting a saved Mac asks first and names the Mac", () => {
  renderToStaticMarkup(createElement(PairingHomeFallback));
  presses.get("Delete Studio")?.();

  expect(forgetTrustedMac).not.toHaveBeenCalled();
  expect(alert).toHaveBeenCalledTimes(1);
  const [, message, buttons] = alert.mock.calls[0]!;
  expect(message).toContain('"Studio"');
  expect(buttons.map(({ text, style }) => ({ text, style }))).toEqual([
    { text: "Cancel", style: "cancel" },
    { text: "Delete", style: "destructive" },
  ]);

  buttons[0]?.onPress?.();
  expect(forgetTrustedMac).not.toHaveBeenCalled();
  buttons[1]?.onPress?.();
  expect(forgetTrustedMac.mock.calls).toEqual([["mac-1"]]);
});

import { type SetStateAction, useEffect, useRef, useState } from "react";
import {
  ActivityIndicator,
  Alert,
  KeyboardAvoidingView,
  Modal,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Switch,
  Text,
  TextInput,
  View,
} from "react-native";

import { GroupedSection } from "@/components/pairing/grouped-list";
import { Screen } from "@/components/ui/screen";
import { SectionCard } from "@/components/ui/section-card";
import { StatusPill } from "@/components/ui/status-pill";
import type { McpServerEntry } from "@/cowork-shared/jsonrpcControlSchemas";
import {
  MAX_DYNAMIC_TYPE_MULTIPLIER,
  minimumTouchTarget,
  useAccessibilityAnnouncement,
  useReducedMotionEnabled,
} from "@/features/accessibility/mobile-accessibility";
import {
  draftFromServer,
  emptyMcpServerDraft as emptyDraft,
  type McpServerDraft,
  toServerConfig,
} from "@/features/cowork/mcpServerDraft";
import {
  type EditableMcpServerSource,
  type McpUpsertServer,
  useMcpStore,
} from "@/features/cowork/mcpStore";
import { getOfflineCacheScope } from "@/features/cowork/offlineCacheStorage";
import { useWorkspaceStore } from "@/features/cowork/workspaceStore";
import { usePairingStore } from "@/features/pairing/pairingStore";
import { isWorkspaceConnectionReady } from "@/features/relay/connectionState";
import { useAppTheme } from "@/theme/use-app-theme";

function transportSummary(server: McpUpsertServer) {
  if (server.transport.type === "stdio") {
    return `${server.transport.command}${server.transport.args?.length ? ` ${server.transport.args.join(" ")}` : ""}`;
  }
  return server.transport.url;
}

function credentialScopeKey(desktopId: string | null, activeWorkspaceCwd: string | null): string {
  return JSON.stringify([desktopId ?? "", activeWorkspaceCwd ?? ""]);
}

function mcpServerKey(
  desktopId: string | null,
  activeWorkspaceCwd: string | null,
  server: Pick<McpServerEntry, "name" | "source" | "pluginId" | "pluginScope">,
): string {
  return JSON.stringify([
    desktopId ?? "",
    activeWorkspaceCwd ?? "",
    server.source,
    server.pluginId ?? "",
    server.pluginScope ?? "",
    server.name,
  ]);
}

export default function McpServersScreen() {
  const theme = useAppTheme();
  const servers = useMcpStore((s) => s.servers);
  const files = useMcpStore((s) => s.files);
  const warnings = useMcpStore((s) => s.warnings);
  const validationByName = useMcpStore((s) => s.validationByName);
  const loading = useMcpStore((s) => s.loading);
  const error = useMcpStore((s) => s.error);
  const fetchServers = useMcpStore((s) => s.fetchServers);
  const upsertServer = useMcpStore((s) => s.upsertServer);
  const validateServer = useMcpStore((s) => s.validateServer);
  const deleteServer = useMcpStore((s) => s.deleteServer);
  const authorizeServer = useMcpStore((s) => s.authorizeServer);
  const callbackServer = useMcpStore((s) => s.callbackServer);
  const setServerApiKey = useMcpStore((s) => s.setServerApiKey);
  const lastAuthChallenge = useMcpStore((s) => s.lastAuthChallenge);
  const lastAuthResult = useMcpStore((s) => s.lastAuthResult);
  const isConnected = usePairingStore((s) => isWorkspaceConnectionReady(s.connectionState));
  const connectedDesktopId = usePairingStore((s) => s.connectionState.connectedMacDeviceId);
  const desktopId = connectedDesktopId ?? getOfflineCacheScope().desktopId;
  const activeWorkspaceCwd = useWorkspaceStore((s) => s.activeWorkspaceCwd);
  const scopeKey = credentialScopeKey(desktopId, activeWorkspaceCwd);
  const scopeRef = useRef({ key: scopeKey, version: 0 });
  if (scopeRef.current.key !== scopeKey) {
    scopeRef.current = { key: scopeKey, version: scopeRef.current.version + 1 };
  }
  const previousScopeKeyRef = useRef(scopeKey);
  const [editorVisible, setEditorVisible] = useState(false);
  const [draft, setDraftState] = useState<McpServerDraft>(emptyDraft);
  const draftRevision = useRef(0);
  const savingRef: { current: boolean } = useRef<boolean>(false);
  const [isSaving, setIsSaving] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [previousName, setPreviousName] = useState<string | undefined>(undefined);
  const [editingSource, setEditingSource] = useState<EditableMcpServerSource | undefined>(
    undefined,
  );
  const [apiKeyDrafts, setApiKeyDrafts] = useState<Record<string, string>>({});
  const [oauthCodeDrafts, setOauthCodeDrafts] = useState<Record<string, string>>({});
  const credentialRequests = useRef(new Set<string>());
  const [credentialPending, setCredentialPending] = useState<Record<string, boolean>>({});
  const reducedMotionEnabled = useReducedMotionEnabled();
  useAccessibilityAnnouncement(localError ?? error ?? (loading ? "Loading integrations" : null));

  const setDraft = (update: SetStateAction<McpServerDraft>) => {
    draftRevision.current += 1;
    setDraftState(update);
  };

  useEffect(() => {
    if (previousScopeKeyRef.current === scopeKey) {
      return;
    }
    previousScopeKeyRef.current = scopeKey;
    credentialRequests.current.clear();
    setApiKeyDrafts({});
    setOauthCodeDrafts({});
    setCredentialPending({});
    draftRevision.current += 1;
    setEditorVisible(false);
    setDraftState(emptyDraft());
    setPreviousName(undefined);
    setEditingSource(undefined);
    setLocalError(null);
    savingRef.current = false;
    setIsSaving(false);
  }, [scopeKey]);

  useEffect(() => {
    if (isConnected && activeWorkspaceCwd) {
      void fetchServers();
    }
  }, [isConnected, activeWorkspaceCwd, fetchServers]);

  const handleDelete = (name: string, source: EditableMcpServerSource) => {
    const requestScope = scopeRef.current;
    Alert.alert("Delete MCP server?", `Remove "${name}" from this ${source} configuration?`, [
      { text: "Cancel", style: "cancel" },
      {
        text: "Delete",
        style: "destructive",
        onPress: () => {
          if (scopeRef.current !== requestScope) return;
          void deleteServer(name, source);
        },
      },
    ]);
  };

  const openCreate = () => {
    setLocalError(null);
    setDraft(emptyDraft());
    setPreviousName(undefined);
    setEditingSource(undefined);
    setEditorVisible(true);
  };

  const openEdit = (server: McpServerEntry) => {
    if (server.source !== "workspace" && server.source !== "user") {
      return;
    }
    setLocalError(null);
    setDraft(draftFromServer(server));
    setPreviousName(server.name);
    setEditingSource(server.source);
    setEditorVisible(true);
  };

  const saveDraft = async () => {
    if (savingRef.current) return;
    const requestScope = scopeRef.current;
    savingRef.current = true;
    setIsSaving(true);
    setLocalError(null);
    const revision = draftRevision.current;
    try {
      const saved = await upsertServer(toServerConfig(draft), previousName, editingSource);
      if (scopeRef.current !== requestScope) return;
      if (!saved || revision !== draftRevision.current) return;
      setEditorVisible(false);
      setDraft(emptyDraft());
      setPreviousName(undefined);
      setEditingSource(undefined);
    } catch (error) {
      if (scopeRef.current !== requestScope) return;
      setLocalError(error instanceof Error ? error.message : "Could not save this integration.");
    } finally {
      if (scopeRef.current === requestScope) {
        savingRef.current = false;
        setIsSaving(false);
      }
    }
  };

  const saveCredential = async (server: McpServerEntry, kind: "api-key" | "oauth") => {
    const name = server.name;
    const lookup = {
      source: server.source,
      pluginId: server.pluginId,
      pluginScope: server.pluginScope,
    };
    const requestScope = scopeRef.current;
    const serverKey = mcpServerKey(desktopId, activeWorkspaceCwd, server);
    const key = `${kind}:${serverKey}`;
    const value = kind === "api-key" ? apiKeyDrafts[serverKey] : oauthCodeDrafts[serverKey];
    if (credentialRequests.current.has(key) || (kind === "api-key" && !value?.trim())) return;
    credentialRequests.current.add(key);
    setCredentialPending((current) => ({ ...current, [key]: true }));
    setLocalError(null);
    try {
      const saved =
        kind === "api-key"
          ? await setServerApiKey(name, (value ?? "").trim(), lookup)
          : await callbackServer(name, value, lookup);
      if (scopeRef.current !== requestScope) return;
      if (saved) {
        const clearDraft = kind === "api-key" ? setApiKeyDrafts : setOauthCodeDrafts;
        clearDraft((current) =>
          current[serverKey] === value ? { ...current, [serverKey]: "" } : current,
        );
      }
    } catch (error) {
      if (scopeRef.current !== requestScope) return;
      setLocalError(error instanceof Error ? error.message : "Could not save these credentials.");
    } finally {
      if (scopeRef.current === requestScope) {
        credentialRequests.current.delete(key);
        setCredentialPending((current) => ({ ...current, [key]: false }));
      }
    }
  };

  if (!isConnected || !activeWorkspaceCwd) {
    return (
      <Screen scroll>
        <SectionCard
          title="MCP Servers"
          description={
            isConnected
              ? "Waiting for the desktop workspace."
              : "Connect to a desktop to manage MCP servers."
          }
        >
          <Text selectable style={{ color: theme.textSecondary, fontSize: 14, lineHeight: 21 }}>
            MCP server management will load here once connected to a workspace.
          </Text>
        </SectionCard>
      </Screen>
    );
  }

  return (
    <Screen scroll avoidKeyboard contentStyle={{ gap: 18 }}>
      <Modal
        visible={editorVisible}
        animationType={reducedMotionEnabled ? "none" : "slide"}
        presentationStyle="pageSheet"
        onRequestClose={() => {
          draftRevision.current += 1;
          setEditorVisible(false);
        }}
        accessibilityViewIsModal
      >
        <KeyboardAvoidingView
          style={{ flex: 1, backgroundColor: theme.background }}
          behavior={Platform.OS === "ios" ? "padding" : undefined}
        >
          <ScrollView
            style={{ flex: 1, backgroundColor: theme.background }}
            contentContainerStyle={{ gap: 16, padding: 20 }}
            keyboardShouldPersistTaps="handled"
          >
            <View
              style={{
                flexDirection: "row",
                justifyContent: "space-between",
                alignItems: "center",
              }}
            >
              <Text
                accessibilityRole="header"
                maxFontSizeMultiplier={MAX_DYNAMIC_TYPE_MULTIPLIER}
                style={{ color: theme.text, fontSize: 22, fontWeight: "800" }}
              >
                {previousName ? "Edit integration" : "New integration"}
              </Text>
              <Pressable
                accessibilityLabel="Close integration editor"
                accessibilityRole="button"
                onPress={() => {
                  draftRevision.current += 1;
                  setEditorVisible(false);
                }}
                style={{ minHeight: minimumTouchTarget(), justifyContent: "center" }}
              >
                <Text style={{ color: theme.primary, fontSize: 16, fontWeight: "700" }}>Close</Text>
              </Pressable>
            </View>

            <SectionCard title="Connection" description="Basic server transport and auth settings.">
              <View style={{ gap: 12 }}>
                <TextInput
                  accessibilityLabel="Integration name"
                  value={draft.name}
                  onChangeText={(value) => setDraft((state) => ({ ...state, name: value }))}
                  placeholder="Server name"
                  placeholderTextColor={theme.textTertiary}
                  autoCapitalize="none"
                  autoCorrect={false}
                  style={{
                    minHeight: minimumTouchTarget(),
                    borderRadius: 14,
                    borderWidth: 1,
                    borderColor: theme.border,
                    backgroundColor: theme.surfaceMuted,
                    color: theme.text,
                    paddingHorizontal: 12,
                    paddingVertical: 10,
                    fontSize: 14,
                  }}
                />

                <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
                  {(["stdio", "http", "sse"] as const).map((transportType) => (
                    <Pressable
                      key={transportType}
                      accessibilityLabel={`${transportType} transport`}
                      accessibilityRole="radio"
                      accessibilityState={{ selected: draft.transportType === transportType }}
                      onPress={() => setDraft((state) => ({ ...state, transportType }))}
                      style={{
                        minHeight: minimumTouchTarget(),
                        justifyContent: "center",
                        borderRadius: 999,
                        borderWidth: 1,
                        borderColor:
                          draft.transportType === transportType ? theme.primary : theme.border,
                        backgroundColor:
                          draft.transportType === transportType ? theme.primary : "transparent",
                        paddingHorizontal: 12,
                        paddingVertical: 7,
                      }}
                    >
                      <Text
                        style={{
                          color:
                            draft.transportType === transportType ? theme.primaryText : theme.text,
                          fontWeight: "700",
                        }}
                      >
                        {transportType}
                      </Text>
                    </Pressable>
                  ))}
                </View>

                {draft.transportType === "stdio" ? (
                  <>
                    <TextInput
                      accessibilityLabel="Integration command"
                      value={draft.command}
                      onChangeText={(value) => setDraft((state) => ({ ...state, command: value }))}
                      placeholder="Command"
                      placeholderTextColor={theme.textTertiary}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        minHeight: minimumTouchTarget(),
                        borderRadius: 14,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: theme.surfaceMuted,
                        color: theme.text,
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        fontSize: 14,
                      }}
                    />
                    <TextInput
                      accessibilityLabel="Integration command arguments"
                      value={draft.args}
                      onChangeText={(value) => setDraft((state) => ({ ...state, args: value }))}
                      placeholder={'["argument", "argument with spaces"]'}
                      accessibilityHint="Arguments as a JSON array. Each string is passed as one argument."
                      multiline
                      placeholderTextColor={theme.textTertiary}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        minHeight: minimumTouchTarget(),
                        borderRadius: 14,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: theme.surfaceMuted,
                        color: theme.text,
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        fontSize: 14,
                      }}
                    />
                    <TextInput
                      accessibilityLabel="Integration working directory"
                      value={draft.cwd}
                      onChangeText={(value) => setDraft((state) => ({ ...state, cwd: value }))}
                      placeholder="Working directory (optional)"
                      placeholderTextColor={theme.textTertiary}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        minHeight: minimumTouchTarget(),
                        borderRadius: 14,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: theme.surfaceMuted,
                        color: theme.text,
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        fontSize: 14,
                      }}
                    />
                  </>
                ) : (
                  <TextInput
                    accessibilityLabel="Integration URL"
                    value={draft.url}
                    onChangeText={(value) => setDraft((state) => ({ ...state, url: value }))}
                    placeholder="https://example.com/mcp"
                    placeholderTextColor={theme.textTertiary}
                    autoCapitalize="none"
                    autoCorrect={false}
                    style={{
                      minHeight: minimumTouchTarget(),
                      borderRadius: 14,
                      borderWidth: 1,
                      borderColor: theme.border,
                      backgroundColor: theme.surfaceMuted,
                      color: theme.text,
                      paddingHorizontal: 12,
                      paddingVertical: 10,
                      fontSize: 14,
                    }}
                  />
                )}

                <View
                  style={{
                    flexDirection: "row",
                    justifyContent: "space-between",
                    alignItems: "center",
                  }}
                >
                  <Text style={{ color: theme.text, fontSize: 15, fontWeight: "700" }}>
                    Required
                  </Text>
                  <Switch
                    accessibilityLabel="Integration required"
                    accessibilityRole="switch"
                    accessibilityState={{ checked: draft.required }}
                    value={draft.required}
                    onValueChange={(value) => setDraft((state) => ({ ...state, required: value }))}
                    trackColor={{ true: theme.primary, false: theme.surfaceMuted }}
                    ios_backgroundColor={theme.surfaceMuted}
                  />
                </View>
              </View>
            </SectionCard>

            <SectionCard
              title="Authentication"
              description="Optional API key or OAuth auth for this integration."
            >
              <View style={{ gap: 12 }}>
                <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
                  {(["none", "api_key", "oauth"] as const).map((authType) => (
                    <Pressable
                      key={authType}
                      accessibilityLabel={`${authType} authentication`}
                      accessibilityRole="radio"
                      accessibilityState={{ selected: draft.authType === authType }}
                      onPress={() => setDraft((state) => ({ ...state, authType }))}
                      style={{
                        minHeight: minimumTouchTarget(),
                        justifyContent: "center",
                        borderRadius: 999,
                        borderWidth: 1,
                        borderColor: draft.authType === authType ? theme.primary : theme.border,
                        backgroundColor:
                          draft.authType === authType ? theme.primary : "transparent",
                        paddingHorizontal: 12,
                        paddingVertical: 7,
                      }}
                    >
                      <Text
                        style={{
                          color: draft.authType === authType ? theme.primaryText : theme.text,
                          fontWeight: "700",
                        }}
                      >
                        {authType}
                      </Text>
                    </Pressable>
                  ))}
                </View>

                {draft.authType === "api_key" ? (
                  <>
                    <TextInput
                      accessibilityLabel="API key header name"
                      value={draft.headerName}
                      onChangeText={(value) =>
                        setDraft((state) => ({ ...state, headerName: value }))
                      }
                      placeholder="Header name"
                      placeholderTextColor={theme.textTertiary}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        minHeight: minimumTouchTarget(),
                        borderRadius: 14,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: theme.surfaceMuted,
                        color: theme.text,
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        fontSize: 14,
                      }}
                    />
                    <TextInput
                      accessibilityLabel="API key prefix"
                      value={draft.prefix}
                      onChangeText={(value) => setDraft((state) => ({ ...state, prefix: value }))}
                      placeholder="Prefix (optional)"
                      placeholderTextColor={theme.textTertiary}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        minHeight: minimumTouchTarget(),
                        borderRadius: 14,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: theme.surfaceMuted,
                        color: theme.text,
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        fontSize: 14,
                      }}
                    />
                  </>
                ) : null}

                {draft.authType === "oauth" ? (
                  <>
                    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
                      {(["auto", "code"] as const).map((oauthMode) => (
                        <Pressable
                          key={oauthMode}
                          accessibilityLabel={`${oauthMode} OAuth mode`}
                          accessibilityRole="radio"
                          accessibilityState={{ selected: draft.oauthMode === oauthMode }}
                          onPress={() => setDraft((state) => ({ ...state, oauthMode }))}
                          style={{
                            minHeight: minimumTouchTarget(),
                            justifyContent: "center",
                            borderRadius: 999,
                            borderWidth: 1,
                            borderColor:
                              draft.oauthMode === oauthMode ? theme.primary : theme.border,
                            backgroundColor:
                              draft.oauthMode === oauthMode ? theme.primary : "transparent",
                            paddingHorizontal: 12,
                            paddingVertical: 7,
                          }}
                        >
                          <Text
                            style={{
                              color: draft.oauthMode === oauthMode ? theme.primaryText : theme.text,
                              fontWeight: "700",
                            }}
                          >
                            {oauthMode}
                          </Text>
                        </Pressable>
                      ))}
                    </View>
                    <TextInput
                      accessibilityLabel="OAuth scope"
                      value={draft.scope}
                      onChangeText={(value) => setDraft((state) => ({ ...state, scope: value }))}
                      placeholder="OAuth scope"
                      placeholderTextColor={theme.textTertiary}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        minHeight: minimumTouchTarget(),
                        borderRadius: 14,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: theme.surfaceMuted,
                        color: theme.text,
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        fontSize: 14,
                      }}
                    />
                    <TextInput
                      accessibilityLabel="OAuth resource"
                      value={draft.resource}
                      onChangeText={(value) => setDraft((state) => ({ ...state, resource: value }))}
                      placeholder="OAuth resource"
                      placeholderTextColor={theme.textTertiary}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        minHeight: minimumTouchTarget(),
                        borderRadius: 14,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: theme.surfaceMuted,
                        color: theme.text,
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        fontSize: 14,
                      }}
                    />
                  </>
                ) : null}
              </View>
            </SectionCard>

            {localError || error ? (
              <Text
                accessibilityRole="alert"
                accessibilityLiveRegion="assertive"
                style={{ color: theme.danger }}
              >
                {localError ?? error}
              </Text>
            ) : null}
            <Pressable
              accessibilityLabel="Save integration"
              accessibilityRole="button"
              accessibilityState={{ busy: isSaving, disabled: isSaving || !draft.name.trim() }}
              disabled={isSaving || !draft.name.trim()}
              onPress={() => {
                void saveDraft();
              }}
              style={({ pressed }) => ({
                minHeight: minimumTouchTarget(),
                justifyContent: "center",
                borderRadius: 999,
                backgroundColor: pressed ? theme.accent : theme.primary,
                paddingHorizontal: 18,
                paddingVertical: 12,
              })}
            >
              <Text
                style={{
                  color: theme.primaryText,
                  fontSize: 15,
                  fontWeight: "700",
                  textAlign: "center",
                }}
              >
                {isSaving ? "Saving…" : "Save integration"}
              </Text>
            </Pressable>
          </ScrollView>
        </KeyboardAvoidingView>
      </Modal>

      {loading && servers.length === 0 ? (
        <View style={{ padding: 40, alignItems: "center" }}>
          <ActivityIndicator size="large" color={theme.primary} />
        </View>
      ) : null}

      {localError || error ? (
        <SectionCard title="Error" description={localError ?? error ?? undefined} />
      ) : null}

      <SectionCard
        title="Workspace integrations"
        description="Add, edit, validate, and migrate MCP servers."
      >
        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 10 }}>
          <Pressable
            accessibilityLabel="Add integration"
            accessibilityRole="button"
            onPress={openCreate}
            style={({ pressed }) => ({
              minHeight: minimumTouchTarget(),
              justifyContent: "center",
              borderRadius: 999,
              backgroundColor: pressed ? theme.accent : theme.primary,
              paddingHorizontal: 16,
              paddingVertical: 11,
            })}
          >
            <Text style={{ color: theme.primaryText, fontWeight: "700" }}>Add integration</Text>
          </Pressable>
        </View>
      </SectionCard>

      {warnings.length > 0 ? (
        <SectionCard
          title="Warnings"
          description="Some integration files or inherited servers need attention."
        >
          <View style={{ gap: 8 }}>
            {warnings.map((warning) => (
              <Text key={warning} style={{ color: theme.warning, fontSize: 13, lineHeight: 18 }}>
                {warning}
              </Text>
            ))}
          </View>
        </SectionCard>
      ) : null}

      {servers.length > 0 ? (
        <GroupedSection title="Configured servers" footer={`${servers.length} MCP servers`}>
          {servers.map((server, index) => {
            const serverKey = mcpServerKey(desktopId, activeWorkspaceCwd, server);
            const apiKeyPending = Boolean(credentialPending[`api-key:${serverKey}`]);
            const oauthPending = Boolean(credentialPending[`oauth:${serverKey}`]);
            const validation = validationByName[server.name];
            const isLast = index === servers.length - 1;
            return (
              <View
                key={serverKey}
                style={{
                  gap: 8,
                  paddingHorizontal: 14,
                  paddingVertical: 12,
                  borderBottomWidth: isLast ? 0 : StyleSheet.hairlineWidth,
                  borderBottomColor: theme.borderMuted,
                }}
              >
                <View
                  style={{
                    flexDirection: "row",
                    justifyContent: "space-between",
                    alignItems: "center",
                  }}
                >
                  <Text style={{ color: theme.text, fontSize: 15, fontWeight: "700", flex: 1 }}>
                    {server.name}
                  </Text>
                  <StatusPill
                    label={server.authMode}
                    tone={
                      server.authMode === "error"
                        ? "danger"
                        : server.authMode === "oauth_pending"
                          ? "warning"
                          : "neutral"
                    }
                  />
                </View>
                <Text
                  selectable
                  maxFontSizeMultiplier={MAX_DYNAMIC_TYPE_MULTIPLIER}
                  style={{ fontSize: 12, color: theme.textSecondary }}
                >
                  {transportSummary(server)}
                </Text>
                <Text style={{ color: theme.textTertiary, fontSize: 11 }}>
                  {server.source}{" "}
                  {server.source === "workspace" || server.source === "user"
                    ? "· editable"
                    : "· inherited"}{" "}
                  {server.authMessage ? `· ${server.authMessage}` : ""}
                </Text>
                {validation ? (
                  <Text
                    style={{
                      color: validation.ok ? theme.success : theme.danger,
                      fontSize: 12,
                      fontWeight: "600",
                    }}
                  >
                    {validation.ok
                      ? `Validated${validation.toolCount ? ` · ${validation.toolCount} tools` : ""}`
                      : validation.message}
                  </Text>
                ) : null}
                {server.auth?.type === "api_key" ? (
                  <View style={{ gap: 8 }}>
                    <TextInput
                      accessibilityLabel={`API key for ${server.name}`}
                      value={apiKeyDrafts[serverKey] ?? ""}
                      onChangeText={(value) => {
                        setApiKeyDrafts((state) => ({ ...state, [serverKey]: value }));
                      }}
                      placeholder="Set API key"
                      placeholderTextColor={theme.textTertiary}
                      secureTextEntry
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        minHeight: minimumTouchTarget(),
                        borderRadius: 14,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: theme.surfaceMuted,
                        color: theme.text,
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        fontSize: 14,
                      }}
                    />
                    <Pressable
                      accessibilityLabel={`Save API key for ${server.name}`}
                      accessibilityRole="button"
                      accessibilityState={{
                        busy: apiKeyPending,
                        disabled: apiKeyPending || !apiKeyDrafts[serverKey]?.trim(),
                      }}
                      disabled={apiKeyPending || !apiKeyDrafts[serverKey]?.trim()}
                      onPress={() => {
                        void saveCredential(server, "api-key");
                      }}
                      style={({ pressed }) => ({
                        minHeight: minimumTouchTarget(),
                        justifyContent: "center",
                        alignSelf: "flex-start",
                        borderRadius: 999,
                        backgroundColor: pressed ? theme.accent : theme.primary,
                        paddingHorizontal: 12,
                        paddingVertical: 8,
                      })}
                    >
                      <Text style={{ color: theme.primaryText, fontWeight: "700", fontSize: 13 }}>
                        Save key
                      </Text>
                    </Pressable>
                  </View>
                ) : null}

                {server.auth?.type === "oauth" ? (
                  <View style={{ gap: 8 }}>
                    <Pressable
                      accessibilityLabel={`Authenticate ${server.name}`}
                      accessibilityRole="button"
                      onPress={() => {
                        void authorizeServer(server.name, {
                          source: server.source,
                          pluginId: server.pluginId,
                          pluginScope: server.pluginScope,
                        });
                      }}
                      style={({ pressed }) => ({
                        minHeight: minimumTouchTarget(),
                        justifyContent: "center",
                        alignSelf: "flex-start",
                        borderRadius: 999,
                        backgroundColor: pressed ? theme.accent : theme.primary,
                        paddingHorizontal: 12,
                        paddingVertical: 8,
                      })}
                    >
                      <Text style={{ color: theme.primaryText, fontWeight: "700", fontSize: 13 }}>
                        Authenticate
                      </Text>
                    </Pressable>
                    {lastAuthChallenge?.name === server.name ? (
                      <View style={{ gap: 8 }}>
                        <Text style={{ color: theme.textSecondary, fontSize: 13, lineHeight: 18 }}>
                          {lastAuthChallenge.instructions}
                        </Text>
                        {lastAuthChallenge.url ? (
                          <Text selectable style={{ color: theme.text, fontSize: 13 }}>
                            {lastAuthChallenge.url}
                          </Text>
                        ) : null}
                        <TextInput
                          accessibilityLabel={`OAuth code for ${server.name}`}
                          value={oauthCodeDrafts[serverKey] ?? ""}
                          onChangeText={(value) => {
                            setOauthCodeDrafts((state) => ({ ...state, [serverKey]: value }));
                          }}
                          placeholder="Paste code if prompted"
                          placeholderTextColor={theme.textTertiary}
                          autoCapitalize="none"
                          autoCorrect={false}
                          style={{
                            minHeight: minimumTouchTarget(),
                            borderRadius: 14,
                            borderWidth: 1,
                            borderColor: theme.border,
                            backgroundColor: theme.surfaceMuted,
                            color: theme.text,
                            paddingHorizontal: 12,
                            paddingVertical: 10,
                            fontSize: 14,
                          }}
                        />
                        <Pressable
                          accessibilityLabel={`Submit OAuth code for ${server.name}`}
                          accessibilityRole="button"
                          accessibilityState={{
                            busy: oauthPending,
                            disabled: oauthPending,
                          }}
                          disabled={oauthPending}
                          onPress={() => {
                            void saveCredential(server, "oauth");
                          }}
                          style={({ pressed }) => ({
                            minHeight: minimumTouchTarget(),
                            justifyContent: "center",
                            alignSelf: "flex-start",
                            borderRadius: 999,
                            borderWidth: 1,
                            borderColor: theme.border,
                            backgroundColor: pressed ? theme.surfaceMuted : "transparent",
                            paddingHorizontal: 12,
                            paddingVertical: 8,
                          })}
                        >
                          <Text style={{ color: theme.text, fontWeight: "700", fontSize: 13 }}>
                            Complete auth
                          </Text>
                        </Pressable>
                      </View>
                    ) : null}
                    {lastAuthResult?.name === server.name ? (
                      <Text
                        style={{
                          color: lastAuthResult.ok ? theme.success : theme.danger,
                          fontSize: 13,
                          fontWeight: "600",
                        }}
                      >
                        {lastAuthResult.message}
                      </Text>
                    ) : null}
                  </View>
                ) : null}

                <View style={{ flexDirection: "row", gap: 8 }}>
                  {server.source === "workspace" || server.source === "user" ? (
                    <Pressable
                      accessibilityLabel={`Edit ${server.name}`}
                      accessibilityRole="button"
                      onPress={() => openEdit(server)}
                      hitSlop={{ top: 10, bottom: 10, left: 8, right: 8 }}
                      style={({ pressed }) => ({
                        minHeight: minimumTouchTarget(),
                        justifyContent: "center",
                        borderRadius: 999,
                        borderWidth: 1,
                        borderColor: theme.border,
                        backgroundColor: pressed ? theme.surfaceMuted : "transparent",
                        paddingHorizontal: 10,
                        paddingVertical: 5,
                      })}
                    >
                      <Text style={{ color: theme.text, fontSize: 12, fontWeight: "600" }}>
                        Edit
                      </Text>
                    </Pressable>
                  ) : null}
                  <Pressable
                    accessibilityLabel={`Validate ${server.name}`}
                    accessibilityRole="button"
                    onPress={() =>
                      void validateServer(server.name, {
                        source: server.source,
                        pluginId: server.pluginId,
                        pluginScope: server.pluginScope,
                      })
                    }
                    hitSlop={{ top: 10, bottom: 10, left: 8, right: 8 }}
                    style={({ pressed }) => ({
                      minHeight: minimumTouchTarget(),
                      justifyContent: "center",
                      borderRadius: 999,
                      borderWidth: 1,
                      borderColor: theme.border,
                      backgroundColor: pressed ? theme.surfaceMuted : "transparent",
                      paddingHorizontal: 10,
                      paddingVertical: 5,
                    })}
                  >
                    <Text style={{ color: theme.text, fontSize: 12, fontWeight: "600" }}>
                      Validate
                    </Text>
                  </Pressable>
                  {server.source === "workspace" || server.source === "user" ? (
                    <Pressable
                      accessibilityLabel={`Delete ${server.name}`}
                      accessibilityRole="button"
                      onPress={() =>
                        handleDelete(server.name, server.source as EditableMcpServerSource)
                      }
                      hitSlop={{ top: 10, bottom: 10, left: 8, right: 8 }}
                      style={({ pressed }) => ({
                        minHeight: minimumTouchTarget(),
                        justifyContent: "center",
                        borderRadius: 999,
                        borderWidth: 1,
                        borderColor: theme.danger,
                        backgroundColor: pressed ? theme.dangerMuted : "transparent",
                        paddingHorizontal: 10,
                        paddingVertical: 5,
                      })}
                    >
                      <Text style={{ color: theme.danger, fontSize: 12, fontWeight: "600" }}>
                        Delete
                      </Text>
                    </Pressable>
                  ) : null}
                </View>
              </View>
            );
          })}
        </GroupedSection>
      ) : !loading ? (
        <SectionCard
          title="No servers"
          description="No MCP servers configured for this workspace."
        />
      ) : null}

      {files.length > 0 ? (
        <SectionCard
          title="Config files"
          description="Workspace and inherited integration files that contributed to this view."
        >
          <View style={{ gap: 8 }}>
            {files.map((file) => (
              <Text
                key={`${file.source}:${file.path}`}
                selectable
                style={{ color: theme.textSecondary, fontSize: 13, lineHeight: 18 }}
              >
                {file.source}: {file.path} {file.parseError ? `· ${file.parseError}` : ""}
              </Text>
            ))}
          </View>
        </SectionCard>
      ) : null}
    </Screen>
  );
}

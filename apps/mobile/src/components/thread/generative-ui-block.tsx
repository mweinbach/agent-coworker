import { type ReactNode, useMemo, useState } from "react";
import { ActivityIndicator, Pressable, Text, View } from "react-native";

import { CodeBlock } from "@/components/thread/code-block";
import {
  type GenerativeUiTone,
  type GenerativeUiView,
  parseGenerativeUi,
} from "@/components/thread/generativeUi";
import { SFSymbol } from "@/components/ui/sf-symbol";
import {
  MAX_DYNAMIC_TYPE_MULTIPLIER,
  minimumTouchTarget,
} from "@/features/accessibility/mobile-accessibility";
import { radius } from "@/theme/tokens";
import { type AppTheme, useAppTheme } from "@/theme/use-app-theme";

type RenderMarkdown = (text: string) => ReactNode;

type GenerativeUiBlockProps = {
  source: string;
  complete: boolean;
  streaming: boolean;
  renderMarkdown: RenderMarkdown;
};

/** Specs may embed large data URLs, which would stall native text layout. */
const MAX_VISIBLE_SOURCE_LENGTH = 20_000;

export function GenerativeUiBlock({
  source,
  complete,
  streaming,
  renderMarkdown,
}: GenerativeUiBlockProps) {
  if (!complete && streaming) return <PendingView />;
  return <SettledView source={source} complete={complete} renderMarkdown={renderMarkdown} />;
}

function SettledView({
  source,
  complete,
  renderMarkdown,
}: Omit<GenerativeUiBlockProps, "streaming">) {
  const view = useMemo(() => parseGenerativeUi(source, complete), [source, complete]);

  switch (view.kind) {
    case "card":
      return <CardView view={view} renderMarkdown={renderMarkdown} />;
    case "stats":
      return <StatsView view={view} />;
    case "callout":
      return <CalloutView view={view} renderMarkdown={renderMarkdown} />;
    case "handoff":
      return <HandoffView view={view} />;
    case "summary":
      return <SummaryView view={view} source={source} />;
  }
}

type ViewOf<Kind extends GenerativeUiView["kind"]> = Extract<GenerativeUiView, { kind: Kind }>;

const TEXT_STYLES = {
  title: { fontSize: 17, lineHeight: 23, fontWeight: "600", letterSpacing: -0.2 },
  heading: { fontSize: 15, lineHeight: 21, fontWeight: "600" },
  body: { fontSize: 15, lineHeight: 22 },
  caption: { fontSize: 13, lineHeight: 19 },
} as const;

function Copy({
  children,
  variant = "body",
  tone = "text",
  header = false,
}: {
  children: ReactNode;
  variant?: keyof typeof TEXT_STYLES;
  tone?: "text" | "textSecondary";
  header?: boolean;
}) {
  const theme = useAppTheme();
  return (
    <Text
      accessibilityRole={header ? "header" : undefined}
      maxFontSizeMultiplier={MAX_DYNAMIC_TYPE_MULTIPLIER}
      selectable
      style={{ ...TEXT_STYLES[variant], color: theme[tone] }}
    >
      {children}
    </Text>
  );
}

function Surface({ children }: { children: ReactNode }) {
  const theme = useAppTheme();
  return (
    <View
      style={{
        gap: 12,
        borderRadius: radius.card,
        borderCurve: "continuous",
        borderWidth: 1,
        borderColor: theme.border,
        backgroundColor: theme.surface,
        padding: 16,
      }}
    >
      {children}
    </View>
  );
}

function toneColors(theme: AppTheme, tone: GenerativeUiTone) {
  switch (tone) {
    case "danger":
      return { ink: theme.danger, fill: theme.dangerMuted };
    case "success":
      return { ink: theme.success, fill: theme.successMuted };
    case "warning":
      return { ink: theme.warning, fill: theme.warningMuted };
    case "info":
    case "accent":
      return { ink: theme.primary, fill: theme.primaryMuted };
  }
}

const TONE_ICONS: Record<GenerativeUiTone, string> = {
  accent: "sparkles",
  info: "info.circle.fill",
  success: "checkmark.circle.fill",
  warning: "exclamationmark.triangle.fill",
  danger: "exclamationmark.triangle.fill",
};

function TitleRow({
  icon,
  tone,
  children,
}: {
  icon: string;
  tone: GenerativeUiTone;
  children: ReactNode;
}) {
  const colors = toneColors(useAppTheme(), tone);
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 12 }}>
      <View
        style={{
          width: 34,
          height: 34,
          borderRadius: radius.lg,
          borderCurve: "continuous",
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: colors.fill,
        }}
      >
        <SFSymbol name={icon} size={18} color={colors.ink} />
      </View>
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>{children}</View>
    </View>
  );
}

function PendingView() {
  const theme = useAppTheme();
  return (
    <View
      accessible
      accessibilityLabel="Building interactive view"
      accessibilityLiveRegion="polite"
      accessibilityRole="progressbar"
      accessibilityState={{ busy: true }}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: 10,
        borderRadius: radius.xl,
        borderCurve: "continuous",
        backgroundColor: theme.surfaceMuted,
        paddingHorizontal: 14,
        paddingVertical: 12,
      }}
    >
      <ActivityIndicator size="small" color={theme.primary} />
      <Copy variant="caption" tone="textSecondary">
        Building interactive view
      </Copy>
    </View>
  );
}

function CardView({
  view,
  renderMarkdown,
}: {
  view: ViewOf<"card">;
  renderMarkdown: RenderMarkdown;
}) {
  return (
    <Surface>
      {view.title || view.subtitle ? (
        <TitleRow icon={TONE_ICONS[view.tone]} tone={view.tone}>
          {view.title ? (
            <Copy variant="title" header>
              {view.title}
            </Copy>
          ) : null}
          {view.subtitle ? (
            <Copy variant="caption" tone="textSecondary">
              {view.subtitle}
            </Copy>
          ) : null}
        </TitleRow>
      ) : null}
      {view.body ? renderMarkdown(view.body) : null}
    </Surface>
  );
}

function StatsView({ view }: { view: ViewOf<"stats"> }) {
  const theme = useAppTheme();
  return (
    <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
      {view.items.map((item, index) => (
        <View
          key={index}
          accessible
          accessibilityLabel={[item.label, item.value, item.hint].filter(Boolean).join(", ")}
          style={{
            flexGrow: 1,
            flexBasis: 138,
            minWidth: 0,
            gap: 3,
            borderRadius: radius.xl,
            borderCurve: "continuous",
            backgroundColor: theme.surfaceMuted,
            paddingHorizontal: 14,
            paddingVertical: 12,
          }}
        >
          {item.label ? (
            <Copy variant="caption" tone="textSecondary">
              {item.label}
            </Copy>
          ) : null}
          <Text
            maxFontSizeMultiplier={MAX_DYNAMIC_TYPE_MULTIPLIER}
            style={{
              color: theme.text,
              fontSize: item.value.length > 12 ? 17 : 24,
              fontWeight: "600",
              fontVariant: ["tabular-nums"],
            }}
          >
            {item.value}
          </Text>
          {item.hint ? (
            <Copy variant="caption" tone="textSecondary">
              {item.hint}
            </Copy>
          ) : null}
        </View>
      ))}
    </View>
  );
}

function CalloutView({
  view,
  renderMarkdown,
}: {
  view: ViewOf<"callout">;
  renderMarkdown: RenderMarkdown;
}) {
  const colors = toneColors(useAppTheme(), view.tone);
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "flex-start",
        gap: 10,
        borderRadius: radius.xl,
        borderCurve: "continuous",
        backgroundColor: colors.fill,
        paddingHorizontal: 14,
        paddingVertical: 12,
      }}
    >
      <SFSymbol
        name={view.tip ? "lightbulb.fill" : TONE_ICONS[view.tone]}
        size={18}
        color={colors.ink}
        style={{ marginTop: 2 }}
      />
      <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
        {view.title ? (
          <Copy variant="heading" header>
            {view.title}
          </Copy>
        ) : null}
        {view.body ? renderMarkdown(view.body) : null}
      </View>
    </View>
  );
}

function HandoffSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <View style={{ gap: 6 }}>
      <Copy variant="caption" tone="textSecondary" header>
        {title}
      </Copy>
      {children}
    </View>
  );
}

function FileLine({ file }: { file: { path: string | null; label: string } }) {
  const theme = useAppTheme();
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
      <SFSymbol name="doc.text" size={16} color={theme.textSecondary} />
      <View style={{ flex: 1, minWidth: 0 }}>
        <Copy>{file.label}</Copy>
        {file.path && file.path !== file.label ? (
          <Copy variant="caption" tone="textSecondary">
            {file.path}
          </Copy>
        ) : null}
      </View>
    </View>
  );
}

function HandoffView({ view }: { view: ViewOf<"handoff"> }) {
  return (
    <Surface>
      <TitleRow icon="doc.text" tone="accent">
        <Copy variant="caption" tone="textSecondary">
          Agent handoff
        </Copy>
        <Copy variant="title" header>
          {view.title}
        </Copy>
      </TitleRow>
      <Copy>{view.summary}</Copy>
      {view.artifact ? (
        <HandoffSection title="Deliverable">
          <FileLine file={view.artifact} />
        </HandoffSection>
      ) : null}
      {view.comparison.length > 0 ? (
        <HandoffSection title="Comparison">
          {view.comparison.map((row, index) => (
            <View key={index} style={{ gap: 2 }}>
              <Copy variant="heading">{row.criterion}</Copy>
              {row.values.map((entry, optionIndex) => (
                <Copy key={optionIndex}>{`${entry.option}: ${entry.value}`}</Copy>
              ))}
            </View>
          ))}
        </HandoffSection>
      ) : null}
      {view.sources.length > 0 ? (
        <HandoffSection title="Cited files">
          {view.sources.map((file, index) => (
            <FileLine key={index} file={file} />
          ))}
        </HandoffSection>
      ) : null}
      {view.question ? (
        <HandoffSection title="Open question">
          <Copy>{view.question}</Copy>
        </HandoffSection>
      ) : null}
      {view.hasDesktopPreview ? (
        <Copy variant="caption" tone="textSecondary">
          A preview is available in the desktop app.
        </Copy>
      ) : null}
    </Surface>
  );
}

function SummaryView({ view, source }: { view: ViewOf<"summary">; source: string }) {
  const theme = useAppTheme();
  const [sourceVisible, setSourceVisible] = useState(false);
  const visibleSource =
    source.length > MAX_VISIBLE_SOURCE_LENGTH
      ? `${source.slice(0, MAX_VISIBLE_SOURCE_LENGTH)}\n(source shortened)`
      : source;

  return (
    <Surface>
      <TitleRow icon="square.grid.2x2" tone="accent">
        <Copy variant="title" header>
          {view.title}
        </Copy>
        <Copy variant="caption" tone="textSecondary">
          {view.note}
        </Copy>
      </TitleRow>
      {view.lines.length > 0 ? (
        <View style={{ gap: 4 }}>
          {view.lines.map((line, index) => (
            <Copy key={index}>{line}</Copy>
          ))}
        </View>
      ) : null}
      {source.trim() ? (
        <Pressable
          accessibilityLabel={`${sourceVisible ? "Hide" : "View"} source for ${view.title}`}
          accessibilityRole="button"
          accessibilityState={{ expanded: sourceVisible }}
          onPress={() => setSourceVisible(!sourceVisible)}
          style={{
            minHeight: minimumTouchTarget(),
            flexDirection: "row",
            alignItems: "center",
            gap: 6,
          }}
        >
          <SFSymbol
            name="chevron.right"
            size={12}
            color={theme.primary}
            style={{ transform: [{ rotate: sourceVisible ? "90deg" : "0deg" }] }}
          />
          <Text
            maxFontSizeMultiplier={MAX_DYNAMIC_TYPE_MULTIPLIER}
            style={{ color: theme.primary, fontSize: 13, fontWeight: "600" }}
          >
            {sourceVisible ? "Hide source" : "View source"}
          </Text>
        </Pressable>
      ) : null}
      {sourceVisible ? <CodeBlock language="ui" content={visibleSource} /> : null}
    </Surface>
  );
}

import { useState } from "react";
import { Pressable, Text, View } from "react-native";

import { minimumTouchTarget } from "@/features/accessibility/mobile-accessibility";
import { useAppTheme } from "@/theme/use-app-theme";

export function CodeBlock({ language, content }: { language: string; content: string }) {
  const theme = useAppTheme();
  const [expanded, setExpanded] = useState(false);
  const lines = content.split("\n");
  const isLong = lines.length > 12;
  const displayContent = isLong && !expanded ? `${lines.slice(0, 10).join("\n")}\n...` : content;

  return (
    <View
      style={{
        borderRadius: 14,
        borderCurve: "continuous",
        overflow: "hidden",
        backgroundColor: theme.surfaceMuted,
        borderWidth: 1,
        borderColor: theme.borderMuted,
      }}
    >
      {language ? (
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 6,
            borderBottomWidth: 1,
            borderBottomColor: theme.borderMuted,
          }}
        >
          <Text
            style={{
              color: theme.textTertiary,
              fontSize: 11,
              fontWeight: "600",
              textTransform: "uppercase",
            }}
          >
            {language}
          </Text>
        </View>
      ) : null}
      <Text
        selectable
        style={{
          fontFamily: theme.fontFamilyMono,
          fontSize: 12,
          lineHeight: 18,
          color: theme.text,
          padding: 12,
        }}
      >
        {displayContent}
      </Text>
      {isLong ? (
        <Pressable
          accessibilityLabel={expanded ? "Collapse code block" : "Expand code block"}
          accessibilityRole="button"
          accessibilityState={{ expanded }}
          onPress={() => setExpanded(!expanded)}
          style={{
            minHeight: minimumTouchTarget(),
            justifyContent: "center",
            paddingHorizontal: 12,
            paddingVertical: 8,
            borderTopWidth: 1,
            borderTopColor: theme.borderMuted,
          }}
        >
          <Text style={{ color: theme.primary, fontSize: 12, fontWeight: "600" }}>
            {expanded ? "Collapse" : `Show all ${lines.length} lines`}
          </Text>
        </Pressable>
      ) : null}
    </View>
  );
}

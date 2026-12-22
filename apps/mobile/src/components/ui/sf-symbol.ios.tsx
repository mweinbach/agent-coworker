import { type SFSymbol as SFSymbolName, SymbolView } from "expo-symbols";
import type { ColorValue, StyleProp, ViewStyle } from "react-native";

type SFSymbolProps = {
  name: string;
  size?: number;
  color: ColorValue;
  style?: StyleProp<ViewStyle>;
};

export function SFSymbol({ name, size = 20, color, style }: SFSymbolProps) {
  return (
    <SymbolView
      accessibilityElementsHidden
      accessible={false}
      name={name as SFSymbolName}
      resizeMode="scaleAspectFit"
      size={size}
      style={style}
      tintColor={color}
    />
  );
}

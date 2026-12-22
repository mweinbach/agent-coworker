export type MarkdownRevisionProps = {
  text: string;
  color?: string;
  variant?: "default" | "reasoning";
  /** The text is still growing, so an unclosed `ui` fence is in progress rather than abandoned. */
  streaming?: boolean;
};

export function areMarkdownRevisionPropsEqual(
  previous: MarkdownRevisionProps,
  next: MarkdownRevisionProps,
): boolean {
  return (
    previous.text === next.text &&
    previous.color === next.color &&
    previous.variant === next.variant &&
    previous.streaming === next.streaming
  );
}

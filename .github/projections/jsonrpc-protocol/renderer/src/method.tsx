import type { ChangeClassification } from "@githubnext/projections-sdk/kit";
import type { ValueItem } from "@githubnext/projections-sdk/kit/react";
import { EntityCard, Fact, Facts, Text, ValueList } from "@githubnext/projections-sdk/kit/react";
import type { SubjectIconName } from "@githubnext/projections-sdk/renderer";
import type { ReactNode } from "react";

/** One entity of the extraction: a JSON-RPC method. */
export interface Method {
  id: string;
  kind: string;
  label: string;
  data?: { namespace?: string; direction?: string; params?: string[]; result?: string[] };
}

export const kindWords: Record<string, string> = {
  request: "Request",
  notification: "Notification",
  "server-request": "Server request",
};

export const kindIcons: Record<string, SubjectIconName> = {
  request: "route",
  notification: "event",
  "server-request": "command",
};

/** Bare methods (initialize, ping, error) first, then the protocol's own namespaces, then the cowork/* control namespace. */
export function compareNamespaces(a: string, b: string) {
  const rank = (ns: string) => (ns === "connection" ? 0 : ns.startsWith("cowork") ? 2 : 1);
  return rank(a) - rank(b) || (a < b ? -1 : a > b ? 1 : 0);
}

export function namespaceOf(method: Method | undefined) {
  return method?.data?.namespace ?? "connection";
}

/** Groups items by their method's namespace, in protocol order, methods sorted by name within. */
export function byNamespace<T>(items: readonly T[], methodOf: (item: T) => Method | undefined) {
  const groups = new Map<string, T[]>();
  for (const item of items) {
    const ns = namespaceOf(methodOf(item));
    groups.set(ns, [...(groups.get(ns) ?? []), item]);
  }
  for (const list of groups.values())
    list.sort((x, y) => ((methodOf(x)?.label ?? "") < (methodOf(y)?.label ?? "") ? -1 : 1));
  return [...groups].sort(([a], [b]) => compareNamespaces(a, b));
}

const fieldName = (field: string) => field.replace(/\??:.*$/, "");

/** A field list's items, each marked against the other revision's when `before` is given. */
export function fieldItems(
  after: string[] | undefined,
  before?: string[] | undefined,
): ValueItem[] {
  if (before === undefined)
    return (after ?? []).map((field) => ({ key: fieldName(field), label: field }));
  const now = new Map((after ?? []).map((field) => [fieldName(field), field]));
  const was = new Map(before.map((field) => [fieldName(field), field]));
  const names = [...new Set([...was.keys(), ...now.keys()])].sort();
  return names.map((name) => {
    const a = now.get(name);
    const b = was.get(name);
    if (a === undefined) return { key: name, label: b, change: "removed" as ChangeClassification };
    if (b === undefined) return { key: name, label: a, change: "added" as ChangeClassification };
    if (a !== b) return { key: name, label: a, was: b, change: "modified" as ChangeClassification };
    return { key: name, label: a };
  });
}

function FieldList({ label, items }: { label: string; items: ValueItem[] }) {
  if (!items.length) return <Text variant="meta">none</Text>;
  return <ValueList label={label} items={items} layout="stack" font="code" />;
}

/** A method's card: its kind and direction, then the fields of its params and, for a request, its result. */
export function MethodCard(props: {
  method: Method;
  before?: Method | undefined;
  label?: ReactNode;
  selected: boolean;
  onSelect: (id: string) => void;
  card: Partial<Parameters<typeof EntityCard>[0]>;
}) {
  const { method, before } = props;
  const hasResult = method.kind !== "notification";
  return (
    <EntityCard
      {...props.card}
      id={props.card.id ?? method.id}
      label={props.label ?? method.label}
      titleFont="code"
      kind={kindWords[method.kind] ?? method.kind}
      icon={kindIcons[method.kind]}
      subtitle={method.data?.direction}
      selected={props.selected}
      onSelect={props.onSelect}
    >
      <Facts>
        <Fact label="Params">
          <FieldList
            label={`${method.label} params`}
            items={fieldItems(method.data?.params, before && (before.data?.params ?? []))}
          />
        </Fact>
        {hasResult && (method.data?.result || before?.data?.result) && (
          <Fact label="Result">
            <FieldList
              label={`${method.label} result`}
              items={fieldItems(method.data?.result, before && (before.data?.result ?? []))}
            />
          </Fact>
        )}
      </Facts>
    </EntityCard>
  );
}

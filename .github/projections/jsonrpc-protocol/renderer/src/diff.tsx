import { diffModel, formatValue, isChanged } from "@githubnext/projections-sdk/kit";
import type { RendererProps } from "@githubnext/projections-sdk/kit/react";
import {
  CardGrid,
  ContentView,
  EmptyDomain,
  Group,
  ValueChange,
} from "@githubnext/projections-sdk/kit/react";
import { useMemo } from "react";
import type { Method } from "./method.js";
import { byNamespace, MethodCard } from "./method.js";

/**
 * Diff mode, the view a comparison opens in: the union of both revisions' methods, grouped by namespace, each card
 * marked with its change, and inside a modified card each param or result field marked where it was added, removed
 * or retyped.
 */
export function DiffView(props: RendererProps) {
  const { model, selectedId, onSelect } = props;
  const diff = useMemo(() => diffModel(model), [model]);
  const groups = useMemo(() => byNamespace(diff.entities, (item) => item.entity as Method), [diff]);

  if (!diff.entities.length)
    return <EmptyDomain>Neither revision has protocol methods.</EmptyDomain>;
  return (
    <ContentView>
      {groups.map(([namespace, items]) => (
        <Group key={namespace} title={namespace} titleFont="code">
          <CardGrid label={`${namespace} methods`}>
            {items.map((item) => {
              const label = item.fields.find(
                (field) => field.source === "entity" && field.key === "label",
              );
              return (
                <MethodCard
                  key={item.id}
                  method={item.entity as Method}
                  before={
                    item.change === "modified" ? (item.before as Method | undefined) : undefined
                  }
                  label={
                    label ? (
                      <ValueChange
                        layout="inline"
                        before={formatValue(label.before)}
                        after={formatValue(label.after)}
                      />
                    ) : undefined
                  }
                  selected={selectedId === item.id}
                  onSelect={onSelect}
                  card={{
                    id: item.id,
                    change: item.row,
                    emphasis: isChanged(item.row) ? props.emphasis(item.row) : 0,
                    mark: item.change,
                  }}
                />
              );
            })}
          </CardGrid>
        </Group>
      ))}
    </ContentView>
  );
}

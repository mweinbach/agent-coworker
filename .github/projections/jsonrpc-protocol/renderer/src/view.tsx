import { createStagedTimeline, current, isChanged } from "@githubnext/projections-sdk/kit";
import type { RendererProps, ViewOptions } from "@githubnext/projections-sdk/kit/react";
import { CardGrid, ContentView, EmptyDomain, Group } from "@githubnext/projections-sdk/kit/react";
import { useMemo } from "react";
import { DiffView } from "./diff.js";
import type { Method } from "./method.js";
import { byNamespace, MethodCard } from "./method.js";

export const options: ViewOptions = {
  // A comparison opens on the host's Changes scope: `model` holds only the changed methods.
  scope: { layout: "subset" },
  nouns: {
    request: { singular: "request", plural: "requests" },
    notification: { singular: "notification", plural: "notifications" },
    "server-request": { singular: "server request", plural: "server requests" },
  },
  subjectNoun: "protocol",
};

/**
 * The jsonrpc-protocol projection: Cowork's JSON-RPC-lite wire protocol as its namespaces (thread, turn, item,
 * task, cowork/session, cowork/provider, …), each method a card saying which way it flows (a client request, a
 * server notification or a server-initiated request) and the fields of its params and result.
 */
export function View(props: RendererProps) {
  return props.diff ? <DiffView {...props} /> : <TimelineView {...props} />;
}

/** Extractions, side by side and animated: every card keeps its place, added ones fade in and removed ones out. */
function TimelineView(props: RendererProps) {
  const { model, schedule, progress, selectedId, onSelect } = props;
  const timeline = useMemo(() => createStagedTimeline(model, schedule), [model, schedule]);
  const groups = useMemo(
    () => byNamespace(model.entities, (row) => (row.after ?? row.before) as Method | undefined),
    [model],
  );

  if (!model.entities.length)
    return <EmptyDomain>This revision has no protocol methods.</EmptyDomain>;
  return (
    <ContentView>
      {groups.map(([namespace, rows]) => (
        <Group key={namespace} title={namespace} titleFont="code">
          <CardGrid label={`${namespace} methods`}>
            {rows.map((row) => {
              const method = current(row, timeline.local(row.id, progress)) as Method;
              return (
                <MethodCard
                  key={row.id}
                  method={method}
                  selected={selectedId === row.id}
                  onSelect={onSelect}
                  card={{
                    id: row.id,
                    change: row,
                    emphasis: isChanged(row) ? props.emphasis(row) : 0,
                    presence: timeline.presence(row.id, progress),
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

/// <reference lib="webworker" />

// ELK runs here, off the UI thread: a few hundred tables take long enough to freeze typing.
import ELK, { ElkExtendedEdge, ElkNode } from 'elkjs/lib/elk.bundled.js';

import { LayoutRequest, LayoutResult, Point } from './layout.model';

const elk = new ELK();

const OPTIONS: Record<string, string> = {
  'elk.algorithm': 'layered',
  'elk.direction': 'RIGHT',
  'elk.edgeRouting': 'ORTHOGONAL',
  'elk.spacing.nodeNode': '40',
  'elk.layered.spacing.nodeNodeBetweenLayers': '90',
  'elk.spacing.componentComponent': '60',
  // Keeps the catalog order where it does not cost crossings, so small edits to a schema do not
  // reshuffle the whole picture.
  'elk.layered.considerModelOrder.strategy': 'NODES_AND_EDGES',
};

interface Message {
  id: number;
  request: LayoutRequest;
}

addEventListener('message', async ({ data }: MessageEvent<Message>) => {
  try {
    const graph: ElkNode = {
      id: 'root',
      layoutOptions: OPTIONS,
      children: data.request.nodes.map((n) => ({ id: n.id, width: n.width, height: n.height })),
      edges: data.request.edges.map((e): ElkExtendedEdge => ({
        id: e.id,
        sources: [e.source],
        targets: [e.target],
      })),
    };
    const laid = await elk.layout(graph);
    postMessage({ id: data.id, result: toResult(laid) });
  } catch (error) {
    postMessage({ id: data.id, error: String(error) });
  }
});

function toResult(laid: ElkNode): LayoutResult {
  const nodes: Record<string, Point> = {};
  for (const child of laid.children ?? []) {
    nodes[child.id] = { x: child.x ?? 0, y: child.y ?? 0 };
  }
  const edges: Record<string, Point[]> = {};
  for (const edge of laid.edges ?? []) {
    const points: Point[] = [];
    for (const section of edge.sections ?? []) {
      points.push(section.startPoint, ...(section.bendPoints ?? []), section.endPoint);
    }
    edges[edge.id] = points;
  }
  return { nodes, edges, width: laid.width ?? 0, height: laid.height ?? 0 };
}

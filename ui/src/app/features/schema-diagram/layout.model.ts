import { Schema, Table } from '../../core/ipc/types';

/** Box metrics shared by the size estimate and the renderer, so text always fits its box. */
export const BOX = {
  header: 28,
  row: 20,
  paddingX: 10,
  paddingBottom: 6,
  /** Column text is monospace at 12px, which makes its width predictable without measuring. */
  charWidth: 7.3,
  /** The header uses a bold proportional font; a wider estimate keeps long names inside. */
  headerCharWidth: 8.2,
  minWidth: 140,
  typeGap: 16,
} as const;

export interface LayoutNodeRequest {
  id: string;
  width: number;
  height: number;
}

export interface LayoutEdgeRequest {
  id: string;
  source: string;
  target: string;
}

export interface LayoutRequest {
  nodes: LayoutNodeRequest[];
  edges: LayoutEdgeRequest[];
}

export interface Point {
  x: number;
  y: number;
}

export interface LayoutResult {
  nodes: Record<string, Point>;
  edges: Record<string, Point[]>;
  width: number;
  height: number;
}

export function tableSize(table: Table): { width: number; height: number } {
  const longestColumn = Math.max(
    0,
    ...table.columns.map(
      (c) => c.name.length * BOX.charWidth + BOX.typeGap + c.data_type.length * BOX.charWidth,
    ),
  );
  const width = Math.ceil(
    Math.max(BOX.minWidth, table.name.length * BOX.headerCharWidth, longestColumn) +
      2 * BOX.paddingX,
  );
  const height = BOX.header + table.columns.length * BOX.row + BOX.paddingBottom;
  return { width, height };
}

export function edgeId(index: number): string {
  return `rel-${index}`;
}

export function layoutRequest(schema: Schema): LayoutRequest {
  const ids = new Set(schema.tables.map((t) => t.id));
  return {
    nodes: schema.tables.map((table) => ({ id: table.id, ...tableSize(table) })),
    edges: schema.relations
      .map((relation, index) => ({
        id: edgeId(index),
        source: relation.from_table,
        target: relation.to_table,
      }))
      // ELK rejects edges to unknown nodes; a relation can point at a table the catalog hid.
      .filter((edge) => ids.has(edge.source) && ids.has(edge.target)),
  };
}

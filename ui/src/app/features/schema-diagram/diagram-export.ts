import { Schema, Table } from '../../core/ipc/types';
import { BOX, Point } from './layout.model';

/** Where each table is drawn, top-left corner and size. */
export type Boxes = ReadonlyMap<string, Point & { width: number; height: number }>;

const MARGIN = 24;

/** The foreign-key columns of each table, from the relations that start there. */
function foreignKeys(schema: Schema): Map<string, Set<string>> {
  const keys = new Map<string, Set<string>>();
  for (const r of schema.relations) {
    const set = keys.get(r.from_table) ?? new Set<string>();
    r.from_columns.forEach((c) => set.add(c));
    keys.set(r.from_table, set);
  }
  return keys;
}

// --- Mermaid -----------------------------------------------------------------------------------

/** Mermaid names allow letters, digits and underscores; anything else becomes an underscore. */
function mermaidName(text: string): string {
  const name = text.replace(/[^A-Za-z0-9_]/g, '_');
  return /^[A-Za-z_]/.test(name) ? name : `_${name}`;
}

function mermaidType(text: string): string {
  return text.replace(/[^A-Za-z0-9_()[\]-]/g, '_') || 'unknown';
}

/** The schema as a Mermaid entity-relationship diagram: tables, columns, keys and relations. */
export function toMermaid(schema: Schema): string {
  const fks = foreignKeys(schema);
  const names = new Map(schema.tables.map((t) => [t.id, mermaidName(t.name)]));
  const lines = ['erDiagram'];
  for (const table of schema.tables) {
    const pk = new Set(table.primary_key);
    const fk = fks.get(table.id) ?? new Set<string>();
    lines.push(`  ${names.get(table.id)} {`);
    for (const column of table.columns) {
      const marks = [pk.has(column.name) ? 'PK' : '', fk.has(column.name) ? 'FK' : '']
        .filter(Boolean)
        .join(', ');
      lines.push(
        `    ${mermaidType(column.data_type)} ${mermaidName(column.name)}${marks ? ' ' + marks : ''}`,
      );
    }
    lines.push('  }');
  }
  for (const r of schema.relations) {
    const from = names.get(r.from_table);
    const to = names.get(r.to_table);
    if (from && to) {
      // Many rows of the referencing table point at one row of the referenced one.
      lines.push(`  ${from} }o--|| ${to} : "${r.from_columns.join(', ').replaceAll('"', "'")}"`);
    }
  }
  return lines.join('\n') + '\n';
}

// --- draw.io ------------------------------------------------------------------------------------

function xml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

/**
 * The diagram as a draw.io file, with each table where it is in dblit: a table shape with one
 * row per column, and an entity-relation edge per relation.
 */
export function toDrawio(schema: Schema, boxes: Boxes): string {
  const cells: string[] = ['<mxCell id="0"/>', '<mxCell id="1" parent="0"/>'];
  const ids = new Map<string, string>();
  const pkFk = foreignKeys(schema);
  schema.tables.forEach((table, t) => {
    const box = boxes.get(table.id) ?? { x: t * 220, y: 0, width: 200, height: 100 };
    const id = `t${t}`;
    ids.set(table.id, id);
    cells.push(
      `<mxCell id="${id}" value="${xml(table.name)}" style="shape=table;startSize=${BOX.header};container=1;collapsible=0;childLayout=tableLayout;fontStyle=1;align=center;" vertex="1" parent="1">` +
        `<mxGeometry x="${Math.round(box.x)}" y="${Math.round(box.y)}" width="${Math.round(box.width)}" height="${BOX.header + table.columns.length * BOX.row}" as="geometry"/></mxCell>`,
    );
    const pk = new Set(table.primary_key);
    const fk = pkFk.get(table.id) ?? new Set<string>();
    table.columns.forEach((column, c) => {
      const mark = pk.has(column.name) ? 'PK ' : fk.has(column.name) ? 'FK ' : '';
      cells.push(
        `<mxCell id="${id}c${c}" value="${xml(`${mark}${column.name}: ${column.data_type}`)}" style="text;align=left;spacingLeft=6;fontFamily=Courier New;" vertex="1" parent="${id}">` +
          `<mxGeometry y="${BOX.header + c * BOX.row}" width="${Math.round(box.width)}" height="${BOX.row}" as="geometry"/></mxCell>`,
      );
    });
  });
  schema.relations.forEach((r, i) => {
    const source = ids.get(r.from_table);
    const target = ids.get(r.to_table);
    if (source && target) {
      cells.push(
        `<mxCell id="r${i}" value="${xml(r.from_columns.join(', '))}" style="edgeStyle=entityRelationEdgeStyle;endArrow=ERmandOne;startArrow=ERmany;" edge="1" parent="1" source="${source}" target="${target}">` +
          `<mxGeometry relative="1" as="geometry"/></mxCell>`,
      );
    }
  });
  return (
    '<?xml version="1.0" encoding="UTF-8"?>\n' +
    '<mxfile host="dblit"><diagram name="Schema"><mxGraphModel><root>\n' +
    cells.join('\n') +
    '\n</root></mxGraphModel></diagram></mxfile>\n'
  );
}

// --- SVG and PNG ------------------------------------------------------------------------------

function bounds(boxes: Boxes): { x: number; y: number; width: number; height: number } {
  const all = [...boxes.values()];
  if (all.length === 0) {
    return { x: 0, y: 0, width: 1, height: 1 };
  }
  const x = Math.min(...all.map((b) => b.x));
  const y = Math.min(...all.map((b) => b.y));
  const right = Math.max(...all.map((b) => b.x + b.width));
  const bottom = Math.max(...all.map((b) => b.y + b.height));
  return { x, y, width: right - x, height: bottom - y };
}

function tableSvg(table: Table, box: Point & { width: number; height: number }): string {
  const pk = new Set(table.primary_key);
  const rows = table.columns
    .map((column, i) => {
      const y = BOX.header + i * BOX.row + 14;
      return (
        `<text x="${BOX.paddingX}" y="${y}" class="col${pk.has(column.name) ? ' key' : ''}">${xml(column.name)}</text>` +
        `<text x="${box.width - BOX.paddingX}" y="${y}" class="type" text-anchor="end">${xml(column.data_type)}</text>`
      );
    })
    .join('');
  return (
    `<g transform="translate(${box.x} ${box.y})">` +
    `<rect width="${box.width}" height="${box.height}" rx="6" class="box"/>` +
    `<rect width="${box.width}" height="${BOX.header}" rx="6" class="head"/>` +
    `<text x="${BOX.paddingX}" y="19" class="name">${xml(table.name)}</text>` +
    rows +
    '</g>'
  );
}

/**
 * A standalone SVG of the whole schema, light colours, every table (the screen draws only what is
 * in view). It is what the PNG is drawn from.
 */
export function toSvg(
  schema: Schema,
  boxes: Boxes,
): { svg: string; width: number; height: number } {
  const b = bounds(boxes);
  const width = Math.ceil(b.width + 2 * MARGIN);
  const height = Math.ceil(b.height + 2 * MARGIN);
  const centre = (id: string) => {
    const box = boxes.get(id);
    return box ? { x: box.x + box.width / 2, y: box.y + box.height / 2 } : null;
  };
  const edges = schema.relations
    .map((r) => {
      const from = centre(r.from_table);
      const to = centre(r.to_table);
      return from && to
        ? `<line x1="${from.x}" y1="${from.y}" x2="${to.x}" y2="${to.y}" class="edge"/>`
        : '';
    })
    .join('');
  const tables = schema.tables
    .map((t) => {
      const box = boxes.get(t.id);
      return box ? tableSvg(t, box) : '';
    })
    .join('');
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="${b.x - MARGIN} ${b.y - MARGIN} ${width} ${height}">` +
    '<style>' +
    '.box{fill:#fff;stroke:#94a3b8}.head{fill:#e2e8f0;stroke:#94a3b8}' +
    '.name{font:bold 13px sans-serif;fill:#0f172a}' +
    '.col{font:12px monospace;fill:#1e293b}.key{font-weight:bold}' +
    '.type{font:12px monospace;fill:#64748b}.edge{stroke:#64748b;stroke-width:1.5}' +
    '</style>' +
    `<rect x="${b.x - MARGIN}" y="${b.y - MARGIN}" width="${width}" height="${height}" fill="#fff"/>` +
    edges +
    tables +
    '</svg>';
  return { svg, width, height };
}

/** Draws the SVG on a canvas at `scale` and returns the PNG bytes. */
export async function svgToPng(
  svg: string,
  width: number,
  height: number,
  scale = 2,
): Promise<Uint8Array> {
  const image = new Image();
  // A data: URL, not a blob: one: the app's content security policy allows images only from
  // itself and data:, and a blob: image would be refused in the real window.
  const url = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
  await new Promise<void>((resolve, reject) => {
    image.onload = () => resolve();
    image.onerror = () => reject(new Error('the diagram could not be drawn'));
    image.src = url;
  });
  // Browsers cap canvas size; a huge schema is drawn smaller rather than not at all.
  const factor = Math.min(scale, 16_000 / Math.max(width, height));
  const canvas = document.createElement('canvas');
  canvas.width = Math.round(width * factor);
  canvas.height = Math.round(height * factor);
  const context = canvas.getContext('2d');
  if (!context) {
    throw new Error('no canvas to draw on');
  }
  context.drawImage(image, 0, 0, canvas.width, canvas.height);
  const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/png'));
  if (!blob) {
    throw new Error('the PNG could not be made');
  }
  return new Uint8Array(await blob.arrayBuffer());
}

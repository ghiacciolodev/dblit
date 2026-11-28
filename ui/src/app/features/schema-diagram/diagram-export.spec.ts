import { shop } from '../../testing/fixtures';
import { Boxes, toDrawio, toMermaid, toSvg } from './diagram-export';

function boxesFor(ids: string[]): Boxes {
  return new Map(ids.map((id, i) => [id, { x: i * 250, y: 40, width: 200, height: 100 }]));
}

describe('diagram export', () => {
  it('writes a Mermaid ER diagram with keys and relations', () => {
    const text = toMermaid(shop);
    expect(text.startsWith('erDiagram\n')).toBe(true);
    for (const table of shop.tables) {
      expect(text).toContain(`  ${table.name} {`);
    }
    for (const r of shop.relations) {
      const from = shop.tables.find((t) => t.id === r.from_table)!.name;
      const to = shop.tables.find((t) => t.id === r.to_table)!.name;
      expect(text).toContain(`  ${from} }o--|| ${to} : "${r.from_columns.join(', ')}"`);
    }
    expect(text).toMatch(/ id PK/);
  });

  it('keeps Mermaid names and types within what it accepts', () => {
    const odd = {
      ...shop,
      tables: [
        {
          ...shop.tables[0],
          name: 'order lines',
          columns: [{ name: 'unit price', data_type: 'DECIMAL(10,2)', nullable: false }],
          primary_key: [],
        },
      ],
      relations: [],
    };
    expect(toMermaid(odd)).toContain('  order_lines {\n    DECIMAL(10_2) unit_price\n  }');
  });

  it('writes draw.io XML with a shape per table at its place and an edge per relation', () => {
    const boxes = boxesFor(shop.tables.map((t) => t.id));
    const text = toDrawio(shop, boxes);
    expect(text).toContain('<mxfile host="dblit">');
    expect(text.match(/shape=table/g)).toHaveLength(shop.tables.length);
    expect(text.match(/edge="1"/g)).toHaveLength(shop.relations.length);
    expect(text).toContain('x="250" y="40"');
    expect(
      new DOMParser().parseFromString(text, 'application/xml').querySelector('parsererror'),
    ).toBeNull();
  });

  it('draws every table in a standalone SVG sized to the diagram', () => {
    const boxes = boxesFor(shop.tables.map((t) => t.id));
    const { svg, width, height } = toSvg(shop, boxes);
    expect(width).toBe(250 * (shop.tables.length - 1) + 200 + 48);
    expect(height).toBe(148);
    const doc = new DOMParser().parseFromString(svg, 'image/svg+xml');
    expect(doc.querySelector('parsererror')).toBeNull();
    expect(doc.querySelectorAll('g').length).toBe(shop.tables.length);
  });
});

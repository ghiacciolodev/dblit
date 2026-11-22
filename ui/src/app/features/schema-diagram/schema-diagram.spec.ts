import { TestBed } from '@angular/core/testing';

import { COMMANDS } from '../../core/ipc/commands';
import { SessionStore } from '../../core/session.store';
import { fakeCommands, fakeLayout, footprint, settle, shop } from '../../testing/fixtures';
import { route } from './geometry';
import { LAYOUT_ENGINE } from './layout-engine';
import { layoutRequest, tableSize } from './layout.model';
import { SchemaDiagram } from './schema-diagram';

async function render(fp = footprint([])) {
  TestBed.configureTestingModule({
    imports: [SchemaDiagram],
    providers: [
      { provide: LAYOUT_ENGINE, useValue: fakeLayout },
      { provide: COMMANDS, useValue: fakeCommands({ analyzeQuery: async () => fp }) },
    ],
  });
  const session = TestBed.inject(SessionStore);
  await session.open();
  session.footprint.set(fp);
  const fixture = TestBed.createComponent(SchemaDiagram);
  fixture.detectChanges();
  await settle();
  fixture.detectChanges();
  return { el: fixture.nativeElement as HTMLElement, session, fixture };
}

describe('SchemaDiagram', () => {
  it('highlights the tables the query uses and the relation between them', async () => {
    const { el } = await render(footprint(['orders', 'customers']));

    expect(el.querySelector('svg')?.classList).toContain('has-hit');
    expect(el.querySelectorAll('.table.hit')).toHaveLength(2);
    expect(el.querySelectorAll('.edge.hit')).toHaveLength(1);
  });

  it('animates the relation a join follows and draws loose joins in red', async () => {
    const { el } = await render(
      footprint(['orders', 'customers', 'products'], {
        joins: [
          { left: 'orders', right: 'customers', relation: 0 },
          { left: 'customers', right: 'products', relation: null },
        ],
      }),
    );

    expect(el.querySelectorAll('.edge.joined')).toHaveLength(1);
    expect(el.querySelectorAll('.loose')).toHaveLength(1);
  });

  it('marks columns by role', async () => {
    const { el } = await render(
      footprint(['orders'], { columns: [['orders', 'customer_id', 'filtered']] }),
    );

    expect(el.querySelectorAll('.used')).toHaveLength(1);
    expect(el.querySelector('.marks')?.textContent).toContain('▽');
  });

  it('draws inferred relations dashed and offers to confirm them', async () => {
    const { el, session, fixture } = await render();

    expect(el.querySelectorAll('.edge.inferred')).toHaveLength(1);
    session.selectedRelation.set(1);
    fixture.detectChanges();
    expect(el.querySelector('.panel')?.textContent).toContain('Confirm');
  });

  it('shows only the neighbourhood in focus mode', async () => {
    const { el, session, fixture } = await render();
    session.selectedTable.set('customers');
    session.focusDepth.set(1);
    fixture.detectChanges();

    const names = [...el.querySelectorAll('.table .title')].map((t) => t.textContent?.trim());
    expect(names).toEqual(['customers', 'orders']);
  });

  it('inserts a clicked column at the cursor, qualified', async () => {
    const { el, session } = await render();
    const inserted: string[] = [];
    session.registerEditor(
      (text) => inserted.push(text),
      () => undefined,
    );

    (el.querySelector('.table .col') as SVGTextElement).dispatchEvent(new MouseEvent('click'));

    expect(inserted).toEqual(['customers.id']);
  });

  it('opens table search with Ctrl+K', async () => {
    const { el, fixture } = await render();
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true }));
    fixture.detectChanges();

    expect(el.querySelector('app-table-search')).not.toBeNull();
  });

  it('announces the used tables for screen readers', async () => {
    const { el } = await render(footprint(['orders']));

    expect(el.querySelector('[aria-live]')?.textContent).toContain('orders');
  });
});

describe('layout model', () => {
  it('sizes a box to fit its longest column', () => {
    const wide = {
      ...shop.tables[0],
      columns: [
        {
          name: 'a_rather_long_column_name',
          data_type: 'TIMESTAMP WITH TIME ZONE',
          nullable: true,
        },
      ],
    };

    expect(tableSize(wide).width).toBeGreaterThan(tableSize(shop.tables[0]).width);
    expect(tableSize(shop.tables[0]).height).toBe(28 + 2 * 20 + 6);
  });

  it('drops relations that point at missing tables', () => {
    const request = layoutRequest({
      ...shop,
      relations: [...shop.relations, { ...shop.relations[0], to_table: 'gone' }],
    });

    expect(request.edges).toHaveLength(2);
  });

  it('routes moved tables with right angles', () => {
    const points = route(
      { x: 0, y: 0, width: 100, height: 50 },
      { x: 300, y: 200, width: 100, height: 50 },
    );

    expect(points[0]).toEqual({ x: 100, y: 25 });
    expect(points[points.length - 1]).toEqual({ x: 300, y: 225 });
    for (let i = 1; i < points.length; i++) {
      const horizontal = points[i].y === points[i - 1].y;
      const vertical = points[i].x === points[i - 1].x;
      expect(horizontal || vertical).toBe(true);
    }
  });
});

import { TestBed } from '@angular/core/testing';

import { fakeLayout, settle, shop } from '../../testing/fixtures';
import { LAYOUT_ENGINE } from './layout-engine';
import { layoutRequest, tableSize } from './layout.model';
import { SchemaDiagram } from './schema-diagram';

async function render(highlighted: string[], partial = false) {
  TestBed.configureTestingModule({
    imports: [SchemaDiagram],
    providers: [{ provide: LAYOUT_ENGINE, useValue: fakeLayout }],
  });
  const fixture = TestBed.createComponent(SchemaDiagram);
  fixture.componentRef.setInput('schema', shop);
  fixture.componentRef.setInput('highlighted', new Set(highlighted));
  fixture.componentRef.setInput('partial', partial);
  fixture.detectChanges();
  await settle();
  fixture.detectChanges();
  return fixture.nativeElement as HTMLElement;
}

describe('SchemaDiagram', () => {
  it('highlights the tables the query uses and the relation between them', async () => {
    const el = await render(['orders', 'customers']);

    expect(el.querySelector('svg')?.classList).toContain('has-hit');
    expect(el.querySelectorAll('.table.hit')).toHaveLength(2);
    expect(el.querySelectorAll('.edge.hit')).toHaveLength(1);
  });

  it('leaves the relation plain when only one end is used', async () => {
    const el = await render(['orders']);

    expect(el.querySelectorAll('.table.hit')).toHaveLength(1);
    expect(el.querySelectorAll('.edge.hit')).toHaveLength(0);
  });

  it('announces the used tables for screen readers', async () => {
    const el = await render(['orders']);

    expect(el.querySelector('[aria-live]')?.textContent).toContain('orders');
  });

  it('marks a partial highlight', async () => {
    const el = await render(['orders'], true);

    expect(el.querySelector('svg')?.classList).toContain('partial');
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

    expect(request.edges).toHaveLength(1);
  });
});

import { TestBed } from '@angular/core/testing';

import { fakeCommands, footprint, opened, result, settle } from '../testing/fixtures';
import { COMMANDS, Commands } from './ipc/commands';
import { ANALYZE_DEBOUNCE_MS, SessionStore } from './session.store';

function setup(overrides: Partial<Commands> = {}) {
  const commands = fakeCommands(overrides);
  TestBed.configureTestingModule({ providers: [{ provide: COMMANDS, useValue: commands }] });
  return TestBed.inject(SessionStore);
}

const pause = () => settle(ANALYZE_DEBOUNCE_MS + 10);

describe('SessionStore', () => {
  it('analyses once after typing pauses', async () => {
    const calls: string[] = [];
    const store = setup({
      analyzeQuery: async (sql) => {
        calls.push(sql);
        return footprint(['orders']);
      },
    });
    await store.open();
    await pause();
    calls.length = 0;

    store.setQuery('SELECT * FROM o');
    store.setQuery('SELECT * FROM or');
    store.setQuery('SELECT * FROM orders');
    await pause();

    expect(calls).toEqual(['SELECT * FROM orders']);
    expect([...store.highlighted()]).toEqual(['orders']);
  });

  it('ignores an answer that arrives after a newer one', async () => {
    const resolvers: ((value: ReturnType<typeof footprint>) => void)[] = [];
    const store = setup({
      analyzeQuery: () => new Promise((resolve) => resolvers.push(resolve)),
    });
    await store.open();
    await pause();

    store.setQuery('SELECT * FROM customers');
    await pause();
    store.setQuery('SELECT * FROM orders');
    await pause();

    // resolvers[0] belongs to the analysis that ran on open.
    resolvers[2](footprint(['orders']));
    resolvers[1](footprint(['customers']));
    await settle();

    expect([...store.highlighted()]).toEqual(['orders']);
  });

  it('groups column roles and joins for the diagram', async () => {
    const store = setup({
      analyzeQuery: async () =>
        footprint(['orders', 'customers'], {
          columns: [
            ['orders', 'customer_id', 'joined'],
            ['orders', 'customer_id', 'filtered'],
          ],
          joins: [
            { left: 'orders', right: 'customers', relation: 0 },
            { left: 'orders', right: 'products', relation: null },
          ],
        }),
    });
    await store.open();
    await pause();

    expect([...(store.columnRoles().get('orders')?.get('customer_id') ?? [])]).toEqual([
      'joined',
      'filtered',
    ]);
    expect([...store.joinedRelations()]).toEqual([0]);
    expect(store.looseJoins()).toEqual([{ from: 'orders', to: 'products' }]);
  });

  it('runs a query, keeps the result and refreshes the history', async () => {
    let historyReads = 0;
    const store = setup({
      queryHistory: async () => {
        historyReads++;
        return [];
      },
    });
    await store.open();
    const before = historyReads;
    store.setQuery('SELECT 1');
    await store.run();
    await settle();

    expect(store.result()).toEqual(result);
    expect(historyReads).toBeGreaterThan(before);
  });

  it('reports a refused query with its code', async () => {
    const store = setup({
      runQuery: async () => {
        throw { code: 'query_refused', message: 'only reads' };
      },
    });
    await store.open();
    await store.run();

    expect(store.runError()).toEqual({ code: 'query_refused', message: 'only reads' });
    expect(store.running()).toBe(false);
  });

  it('focus mode keeps the selected table and its neighbours', async () => {
    const store = setup();
    await store.open();
    store.selectedTable.set('customers');

    store.focusDepth.set(1);
    expect([...(store.focusedTables() ?? [])].sort()).toEqual(['customers', 'orders']);
    store.focusDepth.set(2);
    expect([...(store.focusedTables() ?? [])].sort()).toEqual(['customers', 'orders', 'products']);
    store.focusDepth.set(0);
    expect(store.focusedTables()).toBeNull();
  });

  it('saves a moved table', async () => {
    const saved: unknown[] = [];
    const store = setup({
      saveTablePosition: async (position) => {
        saved.push(position);
        return null;
      },
    });
    await store.open();
    store.moveTable('orders', { x: 10, y: 20 });

    expect(store.positions().get('orders')).toEqual({ x: 10, y: 20 });
    expect(saved).toEqual([{ table_id: 'orders', x: 10, y: 20 }]);
  });

  it('decides on an inferred relation by its key', async () => {
    const keys: string[] = [];
    const store = setup({
      decideRelation: async (key) => {
        keys.push(key);
        return opened.schema;
      },
    });
    await store.open();
    await store.decideRelation(1, 'confirmed');

    expect(keys).toEqual(['orders(id)>products(id)']);
  });

  it('restores a database opened before the interface', async () => {
    const store = setup({ currentDatabase: async () => opened });
    await store.restore();

    expect(store.database()?.name).toBe('shop.sqlite');
  });

  it('shows the error when a file cannot be opened', async () => {
    const store = setup({
      openDatabase: async () => {
        throw { code: 'open_failed', message: 'not a database' };
      },
    });
    await store.open();

    expect(store.error()).toBe('not a database');
  });
});

import { TestBed } from '@angular/core/testing';

import { fakeCommands, footprint, settle } from '../testing/fixtures';
import { COMMANDS, Commands } from './ipc/commands';
import { ANALYZE_DEBOUNCE_MS, SessionStore } from './session.store';

function setup(overrides: Partial<Commands> = {}) {
  const commands = fakeCommands(overrides);
  TestBed.configureTestingModule({ providers: [{ provide: COMMANDS, useValue: commands }] });
  return TestBed.inject(SessionStore);
}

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
    await settle(ANALYZE_DEBOUNCE_MS + 10);
    calls.length = 0;

    store.setQuery('SELECT * FROM o');
    store.setQuery('SELECT * FROM or');
    store.setQuery('SELECT * FROM orders');
    await settle(ANALYZE_DEBOUNCE_MS + 10);

    expect(calls).toEqual(['SELECT * FROM orders']);
    expect([...store.highlighted()]).toEqual(['orders']);
  });

  it('ignores an answer that arrives after a newer one', async () => {
    const resolvers: ((value: ReturnType<typeof footprint>) => void)[] = [];
    const store = setup({
      analyzeQuery: () => new Promise((resolve) => resolvers.push(resolve)),
    });
    await store.open();
    await settle(ANALYZE_DEBOUNCE_MS + 10);

    store.setQuery('SELECT * FROM customers');
    await settle(ANALYZE_DEBOUNCE_MS + 10);
    store.setQuery('SELECT * FROM orders');
    await settle(ANALYZE_DEBOUNCE_MS + 10);

    // resolvers[0] belongs to the analysis that ran on open.
    resolvers[2](footprint(['orders']));
    resolvers[1](footprint(['customers']));
    await settle();

    expect([...store.highlighted()]).toEqual(['orders']);
  });

  it('marks a footprint from an incomplete query as partial', async () => {
    const store = setup({ analyzeQuery: async () => footprint(['orders'], false) });
    await store.open();
    store.setQuery('SELECT * FROM orders WHERE');
    await settle(ANALYZE_DEBOUNCE_MS + 10);

    expect(store.partial()).toBe(true);
  });

  it('keeps the previous database when the picker is cancelled', async () => {
    let answer: Awaited<ReturnType<Commands['openDatabase']>> = null;
    const store = setup({ openDatabase: async () => answer });
    await store.open();
    expect(store.database()).toBeNull();

    answer = (await fakeCommands().openDatabase()) ?? null;
    await store.open();
    const opened = store.database();
    answer = null;
    await store.open();

    expect(store.database()).toBe(opened);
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

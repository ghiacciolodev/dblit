import { TestBed } from '@angular/core/testing';

import { COMMANDS } from '../../core/ipc/commands';
import { SessionStore } from '../../core/session.store';
import { fakeCommands, opened, result, settle } from '../../testing/fixtures';
import { toCsv, toTsv } from './export';
import { ResultsTable, cellText } from './results-table';

describe('ResultsTable', () => {
  function render() {
    TestBed.configureTestingModule({
      imports: [ResultsTable],
      providers: [{ provide: COMMANDS, useValue: fakeCommands() }],
    });
    const session = TestBed.inject(SessionStore);
    const fixture = TestBed.createComponent(ResultsTable);
    return { session, fixture, el: fixture.nativeElement as HTMLElement };
  }

  it('shows headers, row count and aligns numbers right', () => {
    const { session, fixture, el } = render();
    session.result.set(result);
    fixture.detectChanges();

    const headers = [...el.querySelectorAll('[role="columnheader"]')].map((h) =>
      h.textContent?.trim(),
    );
    expect(headers).toEqual(['id', 'name']);
    expect(el.querySelector('.summary')?.textContent).toContain('2 rows');
    expect(el.querySelector('[role="columnheader"].num')?.textContent?.trim()).toBe('id');
  });

  it('exports the rows as CSV and copies them as tab-separated text', async () => {
    const saved: { contents: string; name: string }[] = [];
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    TestBed.configureTestingModule({
      imports: [ResultsTable],
      providers: [
        {
          provide: COMMANDS,
          useValue: fakeCommands({
            saveCsv: async (contents, name) => {
              saved.push({ contents, name });
              return true;
            },
          }),
        },
      ],
    });
    const session = TestBed.inject(SessionStore);
    const fixture = TestBed.createComponent(ResultsTable);
    const el = fixture.nativeElement as HTMLElement;
    session.result.set(result);
    fixture.detectChanges();
    // Both live in the Export menu of the results toolbar.
    const choose = async (label: string) => {
      const trigger = [...el.querySelectorAll<HTMLButtonElement>('button[aria-haspopup]')].find(
        (b) => b.textContent?.includes('Export'),
      )!;
      trigger.click();
      fixture.detectChanges();
      [...el.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')]
        .find((b) => b.textContent?.includes(label))!
        .click();
      await settle();
      fixture.detectChanges();
    };

    await choose('Save as CSV...');
    await choose('Copy as table');

    expect(saved).toEqual([{ contents: toCsv(result), name: 'result.csv' }]);
    expect(writeText).toHaveBeenCalledWith(toTsv(result));
    expect(el.textContent).toContain('Copied.');
  });

  it('clears the results and keeps the query', () => {
    const { session, fixture, el } = render();
    session.query.set('SELECT 1');
    session.result.set(result);
    fixture.detectChanges();

    [...el.querySelectorAll<HTMLButtonElement>('button')]
      .find((b) => b.textContent?.trim() === 'Clear')!
      .click();
    fixture.detectChanges();

    expect(session.result()).toBeNull();
    expect(session.query()).toBe('SELECT 1');
    expect(el.textContent).toContain('Run a query');
  });

  it('says when rows were cut', () => {
    const { session, fixture, el } = render();
    session.result.set({ ...result, truncated: true });
    fixture.detectChanges();

    expect(el.querySelector('.warn')).not.toBeNull();
  });

  it('explains a refused query', () => {
    const { session, fixture, el } = render();
    session.runError.set({ code: 'query_refused', message: 'only reads' });
    fixture.detectChanges();

    expect(el.querySelector('[role="alert"]')?.textContent).toContain('only reads');
  });

  it('runs a heavy query only once the user confirms it', async () => {
    const runs: boolean[] = [];
    TestBed.configureTestingModule({
      imports: [ResultsTable],
      providers: [
        {
          provide: COMMANDS,
          useValue: fakeCommands({
            runQuery: async (_sql, confirmCost) => {
              runs.push(confirmCost);
              return result;
            },
          }),
        },
      ],
    });
    const session = TestBed.inject(SessionStore);
    session.database.set(opened);
    const fixture = TestBed.createComponent(ResultsTable);
    const el = fixture.nativeElement as HTMLElement;
    session.runError.set({
      code: 'cost_above_threshold',
      message: 'the server estimates this query at 250000',
    });
    fixture.detectChanges();
    expect(el.textContent).toContain('Heavy query, not run yet');

    [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Run anyway')!.click();
    await settle();

    expect(runs).toEqual([true]);
  });

  it('renders values as plain text', () => {
    expect(cellText(null)).toBe('NULL');
    expect(cellText(true)).toBe('true');
    expect(cellText('<b>x</b>')).toBe('<b>x</b>');
    expect(cellText(20598.329999999998)).toBe('20598.33');
    expect(cellText(0.1 + 0.2)).toBe('0.3');
    expect(cellText(42)).toBe('42');
  });
});

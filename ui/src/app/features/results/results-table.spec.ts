import { TestBed } from '@angular/core/testing';

import { COMMANDS } from '../../core/ipc/commands';
import { SessionStore } from '../../core/session.store';
import { fakeCommands, result, settle } from '../../testing/fixtures';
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
    const button = (text: string) =>
      [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === text)!;

    button('Export CSV').click();
    await settle();
    button('Copy').click();
    await settle();
    fixture.detectChanges();

    expect(saved).toEqual([{ contents: toCsv(result), name: 'result.csv' }]);
    expect(writeText).toHaveBeenCalledWith(toTsv(result));
    expect(el.textContent).toContain('Copied.');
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

  it('renders values as plain text', () => {
    expect(cellText(null)).toBe('NULL');
    expect(cellText(true)).toBe('true');
    expect(cellText('<b>x</b>')).toBe('<b>x</b>');
    expect(cellText(20598.329999999998)).toBe('20598.33');
    expect(cellText(0.1 + 0.2)).toBe('0.3');
    expect(cellText(42)).toBe('42');
  });
});

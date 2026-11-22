import { footprint } from '../../testing/fixtures';
import { lintDiagnostics, marksFor } from './editor-setup';

describe('editor setup', () => {
  it('turns diagnostics into underlines, without syntax errors and inside the document', () => {
    const fp = footprint([]);
    fp.diagnostics = [
      {
        kind: 'unknown_column',
        severity: 'error',
        message: 'no column x',
        span: { start: 7, end: 8 },
      },
      { kind: 'syntax', severity: 'error', message: 'parse error', span: null },
      {
        kind: 'join_without_relation',
        severity: 'warning',
        message: 'loose',
        span: { start: 20, end: 99 },
      },
    ];

    expect(lintDiagnostics(fp, 30)).toEqual([
      { from: 7, to: 8, severity: 'error', message: 'no column x' },
      { from: 20, to: 30, severity: 'warning', message: 'loose' },
    ]);
  });

  it('marks every place a table appears', () => {
    const fp = footprint(['orders', 'customers'], {
      columns: [['orders', 'id', 'selected']],
    });

    const marks = marksFor('orders', fp, 100);
    expect(marks.map((m) => [m.from, m.to])).toEqual([
      [0, 1],
      [0, 6],
    ]);
    expect(marksFor(null, fp, 100)).toEqual([]);
  });
});

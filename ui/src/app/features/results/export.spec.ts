import { QueryResult } from '../../core/ipc/types';
import { toCsv, toTsv } from './export';

const sample: QueryResult = {
  columns: [
    { name: 'id', kind: 'integer' },
    { name: 'note', kind: 'text' },
    { name: 'total', kind: 'real' },
  ],
  rows: [
    [1, 'plain', 0.1 + 0.2],
    [2, 'with, comma and "quotes"', -5],
    [3, 'line\nbreak', null],
    [4, '=HYPERLINK("http://x")', 1.5],
  ],
  truncated: false,
  elapsed_ms: 1,
};

describe('export', () => {
  it('writes RFC 4180 CSV with a byte order mark', () => {
    const csv = toCsv(sample);
    expect(csv.startsWith('﻿id,note,total\r\n')).toBe(true);
    expect(csv).toContain('1,plain,0.3\r\n');
    expect(csv).toContain('2,"with, comma and ""quotes""",-5\r\n');
    expect(csv).toContain('3,"line\nbreak",\r\n');
  });

  it('keeps text that looks like a formula from running, but not negative numbers', () => {
    const csv = toCsv(sample);
    expect(csv).toContain(`4,"'=HYPERLINK(""http://x"")",1.5`);
    expect(csv).toContain(',-5\r\n');
  });

  it('copies as tab-separated lines without breaking the grid', () => {
    const lines = toTsv(sample).split('\n');
    expect(lines[0]).toBe('id\tnote\ttotal');
    expect(lines[3]).toBe('3\tline break\t');
    expect(lines).toHaveLength(5);
  });
});

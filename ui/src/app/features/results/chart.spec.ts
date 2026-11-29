import { TestBed } from '@angular/core/testing';

import { QueryResult } from '../../core/ipc/types';
import { ResultsChart, chartData } from './chart';

function result(
  columns: [string, QueryResult['columns'][number]['kind']][],
  rows: QueryResult['rows'],
): QueryResult {
  return {
    columns: columns.map(([name, kind]) => ({ name, kind })),
    rows,
    truncated: false,
    elapsed_ms: 1,
  };
}

describe('chartData', () => {
  it('draws categories as bars and reads decimals that arrive as text', () => {
    const data = chartData(
      result(
        [
          ['canale', 'text'],
          ['ordini', 'integer'],
          ['fatturato', 'decimal'],
        ],
        [
          ['web', 1200, '15000.50'],
          ['app', 800, '9800.25'],
        ],
      ),
    );
    expect(data?.kind).toBe('bar');
    expect(data?.x).toBe('canale');
    expect(data?.series).toEqual(['ordini', 'fatturato']);
    expect(data?.points[0]).toEqual({ label: 'web', values: [1200, 15000.5] });
  });

  it('draws dates as a line', () => {
    const data = chartData(
      result(
        [
          ['giorno', 'date'],
          ['n', 'integer'],
        ],
        [
          ['2024-01-01', 3],
          ['2024-01-02', null],
          ['2024-01-03', 5],
        ],
      ),
    );
    expect(data?.kind).toBe('line');
    expect(data?.points[1].values).toEqual([null]);
  });

  it('draws nothing without numbers, with one row or with too many bars', () => {
    expect(
      chartData(
        result(
          [
            ['a', 'text'],
            ['b', 'text'],
          ],
          [
            ['x', 'y'],
            ['z', 'w'],
          ],
        ),
      ),
    ).toBeNull();
    expect(
      chartData(
        result(
          [
            ['a', 'text'],
            ['n', 'integer'],
          ],
          [['x', 1]],
        ),
      ),
    ).toBeNull();
    const many = Array.from({ length: 61 }, (_, i) => [`k${i}`, i]);
    expect(
      chartData(
        result(
          [
            ['a', 'text'],
            ['n', 'integer'],
          ],
          many,
        ),
      ),
    ).toBeNull();
  });
});

describe('ResultsChart', () => {
  it('draws one bar per value with a readable description', () => {
    const fixture = TestBed.createComponent(ResultsChart);
    fixture.componentRef.setInput(
      'data',
      chartData(
        result(
          [
            ['canale', 'text'],
            ['ordini', 'integer'],
          ],
          [
            ['web', 1200],
            ['app', 800],
            ['negozio', 300],
          ],
        ),
      ),
    );
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelectorAll('rect.bar')).toHaveLength(3);
    expect(el.querySelector('svg')?.getAttribute('aria-label')).toBe(
      'Bar chart of ordini by canale, 3 bars',
    );
    expect(el.querySelector('rect.bar title')?.textContent).toBe('web, ordini: 1200');
  });
});

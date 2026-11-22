import { ScrollingModule } from '@angular/cdk/scrolling';
import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';

import { Cell, CellKind } from '../../core/ipc/types';
import { SessionStore } from '../../core/session.store';

const ROW_HEIGHT = 26;
const CHAR_WIDTH = 7.5;
const MIN_WIDTH = 72;
const MAX_WIDTH = 360;
/** Rows sampled to size columns: enough to be representative, cheap on 100k rows. */
const SAMPLE_ROWS = 50;

const NUMERIC: ReadonlySet<CellKind> = new Set<CellKind>(['integer', 'real', 'decimal']);

/** Values always render as text through interpolation, never as HTML. */
export function cellText(cell: Cell): string {
  if (cell === null) {
    return 'NULL';
  }
  if (typeof cell === 'number' && !Number.isInteger(cell)) {
    // A double has 15 reliable significant digits; beyond them SUM(0.1 + 0.2) shows noise
    // such as 0.30000000000000004 that is not in the data.
    return String(Number(cell.toPrecision(15)));
  }
  return typeof cell === 'string' ? cell : String(cell);
}

@Component({
  selector: 'app-results-table',
  imports: [ScrollingModule],
  templateUrl: './results-table.html',
  styleUrl: './results-table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ResultsTable {
  protected readonly session = inject(SessionStore);
  protected readonly rowHeight = ROW_HEIGHT;
  protected readonly text = cellText;

  protected readonly result = this.session.result;

  protected readonly widths = computed(() => {
    const result = this.result();
    if (!result) {
      return [];
    }
    const sample = result.rows.slice(0, SAMPLE_ROWS);
    return result.columns.map((column, i) => {
      const longest = Math.max(
        column.name.length + 2,
        ...sample.map((row) => cellText(row[i] ?? null).length),
      );
      return Math.round(Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, longest * CHAR_WIDTH + 16)));
    });
  });

  protected readonly totalWidth = computed(() => this.widths().reduce((a, b) => a + b, 0));

  protected readonly numeric = computed(
    () => this.result()?.columns.map((c) => NUMERIC.has(c.kind)) ?? [],
  );
}

import { Cell } from '../../core/ipc/types';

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

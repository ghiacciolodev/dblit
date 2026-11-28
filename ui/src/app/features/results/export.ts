import { Cell, QueryResult } from '../../core/ipc/types';
import { cellText } from './results-table';

/**
 * Text a spreadsheet would run as a formula. A cell from the database that starts with one of
 * these gets a leading apostrophe, so opening the file never executes it (CSV injection).
 * Numbers are left alone: -5 is data, not a formula.
 */
const FORMULA_START = /^[=+\-@\t\r]/;

function field(cell: Cell): string {
  if (cell === null) {
    return '';
  }
  const text = cellText(cell);
  return typeof cell === 'string' && FORMULA_START.test(text) ? `'${text}` : text;
}

function quoted(text: string): string {
  return /[",\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

/**
 * The result as CSV (RFC 4180): comma separated, CRLF line ends, NULL as an empty field. A byte
 * order mark first, so Excel reads accented letters as UTF-8.
 */
export function toCsv(result: QueryResult): string {
  const lines = [
    result.columns.map((c) => quoted(c.name)),
    ...result.rows.map((row) => row.map((cell) => quoted(field(cell)))),
  ];
  return '﻿' + lines.map((line) => line.join(',')).join('\r\n') + '\r\n';
}

/** The result as tab-separated text, which spreadsheets split into cells when pasted. */
export function toTsv(result: QueryResult): string {
  // Tabs and line breaks inside a value would split it; a space keeps the grid intact.
  const clean = (text: string) => text.replace(/[\t\r\n]+/g, ' ');
  const lines = [
    result.columns.map((c) => clean(c.name)),
    ...result.rows.map((row) => row.map((cell) => clean(field(cell)))),
  ];
  return lines.map((line) => line.join('\t')).join('\n');
}

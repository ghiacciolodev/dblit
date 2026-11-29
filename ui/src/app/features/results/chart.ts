import { ChangeDetectionStrategy, Component, computed, input } from '@angular/core';

import { Cell, CellKind, QueryResult } from '../../core/ipc/types';
import { cellText } from './cell';

const NUMERIC: ReadonlySet<CellKind> = new Set<CellKind>(['integer', 'real', 'decimal']);
const TIME: ReadonlySet<CellKind> = new Set<CellKind>(['date', 'timestamp']);
/** More bars than this are not readable; more points are fine on a line. */
const MAX_BARS = 60;
const MAX_POINTS = 2000;
const MAX_SERIES = 3;

export interface ChartData {
  kind: 'bar' | 'line';
  x: string;
  series: string[];
  points: { label: string; values: (number | null)[] }[];
}

/** Big integers and decimals arrive as text to keep their precision; a chart only needs a number. */
function number(cell: Cell): number | null {
  if (typeof cell === 'number') {
    return Number.isFinite(cell) ? cell : null;
  }
  if (typeof cell === 'string' && cell.trim() !== '') {
    const value = Number(cell);
    return Number.isFinite(value) ? value : null;
  }
  return null;
}

/**
 * What a result can be drawn as: the first column that is not a number gives the labels, the
 * numeric columns (up to three) the values. A date or a number on the first column gives a
 * line, anything else bars. Null when nothing numeric is there, or the shape is not a chart.
 */
export function chartData(result: QueryResult): ChartData | null {
  const columns = result.columns;
  if (columns.length < 2 || result.rows.length < 2) {
    return null;
  }
  const numeric = columns.map((c) => NUMERIC.has(c.kind));
  let xIndex = numeric.findIndex((n) => !n);
  if (xIndex === -1) {
    xIndex = 0;
  }
  const seriesIndexes = columns
    .map((_, i) => i)
    .filter((i) => i !== xIndex && numeric[i])
    .slice(0, MAX_SERIES);
  if (seriesIndexes.length === 0) {
    return null;
  }
  const xKind = columns[xIndex].kind;
  const kind = TIME.has(xKind) || NUMERIC.has(xKind) ? 'line' : 'bar';
  const limit = kind === 'bar' ? MAX_BARS : MAX_POINTS;
  if (result.rows.length > limit) {
    return null;
  }
  return {
    kind,
    x: columns[xIndex].name,
    series: seriesIndexes.map((i) => columns[i].name),
    points: result.rows.map((row) => ({
      label: cellText(row[xIndex] ?? null),
      values: seriesIndexes.map((i) => number(row[i] ?? null)),
    })),
  };
}

const WIDTH = 720;
const HEIGHT = 300;
const PAD = { top: 16, right: 16, bottom: 56, left: 64 };
const SERIES_CLASSES = ['s0', 's1', 's2'];

/** "Nice" round steps for the value axis: 1, 2 or 5 times a power of ten. */
function ticks(max: number, min: number): number[] {
  const span = max - min || Math.abs(max) || 1;
  const rough = span / 5;
  const power = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 5, 10].map((m) => m * power).find((s) => s >= rough) ?? rough;
  const start = Math.floor(min / step) * step;
  const out: number[] = [];
  for (let v = start; v <= max + step / 2; v += step) {
    out.push(Number(v.toPrecision(12)));
  }
  return out;
}

/** A result drawn as bars or lines, in SVG: no library, nothing evaluated, colours from the theme. */
@Component({
  selector: 'app-results-chart',
  template: `
    @if (layout(); as l) {
      <svg
        [attr.viewBox]="'0 0 ' + width + ' ' + height"
        role="img"
        [attr.aria-label]="l.description"
        preserveAspectRatio="xMidYMid meet"
      >
        @for (t of l.ticks; track t.value) {
          <line
            class="grid"
            [attr.x1]="pad.left"
            [attr.x2]="width - pad.right"
            [attr.y1]="t.y"
            [attr.y2]="t.y"
          />
          <text class="tick" [attr.x]="pad.left - 6" [attr.y]="t.y + 4" text-anchor="end">
            {{ t.text }}
          </text>
        }
        @if (l.kind === 'bar') {
          @for (bar of l.bars; track $index) {
            <rect
              [attr.class]="'bar ' + bar.css"
              [attr.x]="bar.x"
              [attr.y]="bar.y"
              [attr.width]="bar.w"
              [attr.height]="bar.h"
            >
              <title>{{ bar.title }}</title>
            </rect>
          }
        } @else {
          @for (line of l.lines; track $index) {
            <polyline [attr.class]="'line ' + line.css" [attr.points]="line.points" />
          }
        }
        @for (label of l.labels; track $index) {
          <text
            class="label"
            [attr.transform]="
              'translate(' + label.x + ' ' + (height - pad.bottom + 14) + ') rotate(30)'
            "
          >
            {{ label.text }}
          </text>
        }
      </svg>
      <ul class="legend">
        @for (name of l.series; track name; let i = $index) {
          <li><span [class]="'swatch ' + seriesClass(i)"></span>{{ name }}</li>
        }
      </ul>
    }
  `,
  styles: `
    :host {
      display: block;
      padding: 0.5rem 0.75rem;
    }
    svg {
      width: 100%;
      max-height: 22rem;
    }
    .grid {
      stroke: var(--border);
      stroke-width: 1;
    }
    .tick,
    .label {
      fill: var(--text-muted);
      font-size: 11px;
    }
    .bar.s0,
    .swatch.s0 {
      fill: var(--accent);
      background: var(--accent);
    }
    .bar.s1,
    .swatch.s1 {
      fill: var(--syntax-keyword);
      background: var(--syntax-keyword);
    }
    .bar.s2,
    .swatch.s2 {
      fill: var(--syntax-number);
      background: var(--syntax-number);
    }
    .line {
      fill: none;
      stroke-width: 2;
    }
    .line.s0 {
      stroke: var(--accent);
    }
    .line.s1 {
      stroke: var(--syntax-keyword);
    }
    .line.s2 {
      stroke: var(--syntax-number);
    }
    .legend {
      display: flex;
      gap: 1rem;
      margin: 0.25rem 0 0;
      padding: 0;
      list-style: none;
      font-size: 0.8125rem;
    }
    .swatch {
      display: inline-block;
      width: 0.75rem;
      height: 0.75rem;
      margin-right: 0.375rem;
      border-radius: 2px;
      vertical-align: -1px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ResultsChart {
  readonly data = input.required<ChartData>();
  protected readonly width = WIDTH;
  protected readonly height = HEIGHT;
  protected readonly pad = PAD;

  protected seriesClass(i: number): string {
    return SERIES_CLASSES[i] ?? 's0';
  }

  protected readonly layout = computed(() => {
    const d = this.data();
    const values = d.points.flatMap((p) => p.values).filter((v): v is number => v !== null);
    if (values.length === 0) {
      return null;
    }
    const min = Math.min(0, ...values);
    const max = Math.max(...values);
    const marks = ticks(max, min);
    const top = Math.max(max, marks.at(-1) ?? max);
    const bottom = Math.min(min, marks[0] ?? min);
    const plotW = WIDTH - PAD.left - PAD.right;
    const plotH = HEIGHT - PAD.top - PAD.bottom;
    const y = (v: number) => PAD.top + plotH - ((v - bottom) / (top - bottom || 1)) * plotH;
    const slot = plotW / d.points.length;
    // Only every n-th label fits under the axis.
    const every = Math.max(1, Math.ceil(d.points.length / 24));
    const bars =
      d.kind === 'bar'
        ? d.points.flatMap((p, i) =>
            p.values.map((v, s) => {
              const w = (slot * 0.8) / d.series.length;
              const value = v ?? 0;
              return {
                x: PAD.left + i * slot + slot * 0.1 + s * w,
                y: Math.min(y(value), y(0)),
                w,
                h: Math.abs(y(value) - y(0)),
                css: SERIES_CLASSES[s],
                title: `${p.label}, ${d.series[s]}: ${v ?? 'NULL'}`,
              };
            }),
          )
        : [];
    const lines =
      d.kind === 'line'
        ? d.series.map((_, s) => ({
            css: SERIES_CLASSES[s],
            points: d.points
              .map((p, i) =>
                p.values[s] === null ? null : `${PAD.left + (i + 0.5) * slot},${y(p.values[s]!)}`,
              )
              .filter((xy) => xy !== null)
              .join(' '),
          }))
        : [];
    return {
      kind: d.kind,
      series: d.series,
      ticks: marks.map((value) => ({ value, y: y(value), text: value.toLocaleString() })),
      bars,
      lines,
      labels: d.points
        .map((p, i) => ({ text: p.label.slice(0, 18), x: PAD.left + (i + 0.5) * slot, i }))
        .filter((l) => l.i % every === 0),
      description:
        d.kind === 'bar'
          ? $localize`:@@chart.bars:Bar chart of ${d.series.join(', ')}:series: by ${d.x}:x:, ${d.points.length}:count: bars`
          : $localize`:@@chart.lines:Line chart of ${d.series.join(', ')}:series: by ${d.x}:x:, ${d.points.length}:count: points`,
    };
  });
}

import { Point } from './layout.model';

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export function intersects(a: Rect, b: Rect): boolean {
  return a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;
}

export function center(r: Rect): Point {
  return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
}

export function bounds(rects: Iterable<Rect>): Rect {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const r of rects) {
    minX = Math.min(minX, r.x);
    minY = Math.min(minY, r.y);
    maxX = Math.max(maxX, r.x + r.width);
    maxY = Math.max(maxY, r.y + r.height);
  }
  if (!Number.isFinite(minX)) {
    return { x: 0, y: 0, width: 0, height: 0 };
  }
  return { x: minX, y: minY, width: maxX - minX, height: maxY - minY };
}

/**
 * An orthogonal path between two boxes, for relations whose ends the user moved: ELK's routes
 * are only valid for the positions it computed.
 */
export function route(from: Rect, to: Rect): Point[] {
  const a = center(from);
  const b = center(to);
  if (from.x + from.width < to.x || to.x + to.width < from.x) {
    // Side by side: leave from the facing sides and turn halfway.
    const rightward = from.x + from.width < to.x;
    const sx = rightward ? from.x + from.width : from.x;
    const tx = rightward ? to.x : to.x + to.width;
    const mid = (sx + tx) / 2;
    return [
      { x: sx, y: a.y },
      { x: mid, y: a.y },
      { x: mid, y: b.y },
      { x: tx, y: b.y },
    ];
  }
  // Stacked: leave from top or bottom.
  const downward = a.y < b.y;
  const sy = downward ? from.y + from.height : from.y;
  const ty = downward ? to.y : to.y + to.height;
  const mid = (sy + ty) / 2;
  return [
    { x: a.x, y: sy },
    { x: a.x, y: mid },
    { x: b.x, y: mid },
    { x: b.x, y: ty },
  ];
}

export function pathData(points: Point[]): string {
  return points.map((p, i) => `${i === 0 ? 'M' : 'L'}${p.x} ${p.y}`).join(' ');
}

import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  computed,
  effect,
  inject,
  input,
  signal,
  untracked,
  viewChild,
} from '@angular/core';

import { Schema } from '../../core/ipc/types';
import { LAYOUT_ENGINE } from './layout-engine';
import { BOX, LayoutResult, edgeId, layoutRequest, tableSize } from './layout.model';

interface View {
  x: number;
  y: number;
  k: number;
}

const MIN_ZOOM = 0.1;
const MAX_ZOOM = 3;
const FIT_MARGIN = 24;
const KEY_PAN = 60;
const KEY_ZOOM = 1.25;

@Component({
  selector: 'app-schema-diagram',
  templateUrl: './schema-diagram.html',
  styleUrl: './schema-diagram.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SchemaDiagram {
  readonly schema = input.required<Schema>();
  readonly highlighted = input<ReadonlySet<string>>(new Set());
  /** The highlight comes from an incomplete query and may change as typing goes on. */
  readonly partial = input(false);

  private readonly engine = inject(LAYOUT_ENGINE);
  private readonly svg = viewChild.required<ElementRef<SVGSVGElement>>('canvas');

  protected readonly box = BOX;
  protected readonly layout = signal<LayoutResult | null>(null);
  protected readonly layoutError = signal<string | null>(null);
  protected readonly view = signal<View>({ x: 0, y: 0, k: 1 });
  protected readonly transform = computed(() => {
    const { x, y, k } = this.view();
    return `translate(${x} ${y}) scale(${k})`;
  });

  protected readonly anyHighlighted = computed(() => this.highlighted().size > 0);

  protected readonly tables = computed(() => {
    const layout = this.layout();
    if (!layout) {
      return [];
    }
    const highlighted = this.highlighted();
    return this.schema().tables.map((table) => {
      const at = layout.nodes[table.id] ?? { x: 0, y: 0 };
      const keys = new Set(table.primary_key);
      return {
        table,
        ...tableSize(table),
        transform: `translate(${at.x} ${at.y})`,
        hit: highlighted.has(table.id),
        columns: table.columns.map((column, i) => ({
          column,
          y: BOX.header + i * BOX.row + 14,
          key: keys.has(column.name),
        })),
      };
    });
  });

  protected readonly edges = computed(() => {
    const layout = this.layout();
    if (!layout) {
      return [];
    }
    const highlighted = this.highlighted();
    return this.schema().relations.flatMap((relation, index) => {
      const points = layout.edges[edgeId(index)];
      if (!points?.length) {
        return [];
      }
      const end = points[points.length - 1];
      return [
        {
          id: edgeId(index),
          d: points.map((p, i) => `${i === 0 ? 'M' : 'L'}${p.x} ${p.y}`).join(' '),
          end,
          hit: highlighted.has(relation.from_table) && highlighted.has(relation.to_table),
        },
      ];
    });
  });

  /** Read by screen readers, which cannot see the highlight. */
  protected readonly announcement = computed(() => {
    const names = this.tables()
      .filter((t) => t.hit)
      .map((t) => t.table.name);
    return names.length ? names.join(', ') : '';
  });

  private layoutSeq = 0;
  private drag: { pointerX: number; pointerY: number; from: View } | null = null;

  constructor() {
    effect(() => {
      const schema = this.schema();
      untracked(() => void this.runLayout(schema));
    });
  }

  protected onWheel(event: WheelEvent): void {
    event.preventDefault();
    const point = this.localPoint(event);
    this.zoomAt(point.x, point.y, Math.exp(-event.deltaY * 0.0015));
  }

  protected onPointerDown(event: PointerEvent): void {
    if (event.button !== 0) {
      return;
    }
    (event.currentTarget as Element).setPointerCapture(event.pointerId);
    this.drag = { pointerX: event.clientX, pointerY: event.clientY, from: this.view() };
  }

  protected onPointerMove(event: PointerEvent): void {
    if (!this.drag) {
      return;
    }
    const { pointerX, pointerY, from } = this.drag;
    this.view.set({
      ...from,
      x: from.x + event.clientX - pointerX,
      y: from.y + event.clientY - pointerY,
    });
  }

  protected onPointerUp(): void {
    this.drag = null;
  }

  protected onKeyDown(event: KeyboardEvent): void {
    const rect = this.svg().nativeElement.getBoundingClientRect();
    const pan = (dx: number, dy: number) =>
      this.view.update((v) => ({ ...v, x: v.x + dx, y: v.y + dy }));
    const actions: Record<string, () => void> = {
      '+': () => this.zoomAt(rect.width / 2, rect.height / 2, KEY_ZOOM),
      '=': () => this.zoomAt(rect.width / 2, rect.height / 2, KEY_ZOOM),
      '-': () => this.zoomAt(rect.width / 2, rect.height / 2, 1 / KEY_ZOOM),
      '0': () => this.fit(),
      ArrowLeft: () => pan(KEY_PAN, 0),
      ArrowRight: () => pan(-KEY_PAN, 0),
      ArrowUp: () => pan(0, KEY_PAN),
      ArrowDown: () => pan(0, -KEY_PAN),
    };
    const action = actions[event.key];
    if (action) {
      event.preventDefault();
      action();
    }
  }

  protected fit(): void {
    const layout = this.layout();
    const rect = this.svg().nativeElement.getBoundingClientRect();
    if (!layout || rect.width === 0 || rect.height === 0) {
      return;
    }
    const k = clamp(
      Math.min(
        (rect.width - 2 * FIT_MARGIN) / Math.max(layout.width, 1),
        (rect.height - 2 * FIT_MARGIN) / Math.max(layout.height, 1),
        1.2,
      ),
      MIN_ZOOM,
      MAX_ZOOM,
    );
    this.view.set({
      k,
      x: (rect.width - layout.width * k) / 2,
      y: (rect.height - layout.height * k) / 2,
    });
  }

  private zoomAt(px: number, py: number, factor: number): void {
    this.view.update((v) => {
      const k = clamp(v.k * factor, MIN_ZOOM, MAX_ZOOM);
      // Keep the point under the cursor fixed while the scale changes.
      const ratio = k / v.k;
      return { k, x: px - (px - v.x) * ratio, y: py - (py - v.y) * ratio };
    });
  }

  private localPoint(event: MouseEvent): { x: number; y: number } {
    const rect = this.svg().nativeElement.getBoundingClientRect();
    return { x: event.clientX - rect.left, y: event.clientY - rect.top };
  }

  private async runLayout(schema: Schema): Promise<void> {
    const seq = ++this.layoutSeq;
    try {
      const result = await this.engine.layout(layoutRequest(schema));
      if (seq === this.layoutSeq) {
        this.layout.set(result);
        this.layoutError.set(null);
        this.fit();
      }
    } catch (error) {
      if (seq === this.layoutSeq) {
        this.layoutError.set(String(error));
      }
    }
  }
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

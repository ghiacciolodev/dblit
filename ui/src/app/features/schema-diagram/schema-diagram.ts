import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  afterNextRender,
  computed,
  effect,
  inject,
  signal,
  untracked,
  viewChild,
} from '@angular/core';

import { COMMANDS } from '../../core/ipc/commands';
import { UiCommands } from '../../core/ui-commands';
import { Icon } from '../../shared/icon';
import { MenuButton, MenuEntry } from '../../shared/menu';
import { ColumnRole, Decision, Relation, Schema, Table, errorMessage } from '../../core/ipc/types';
import { Point, SessionStore } from '../../core/session.store';
import { svgToPng, toDrawio, toMermaid, toSvg } from './diagram-export';
import { Rect, bounds, center, intersects, pathData, route } from './geometry';
import { LAYOUT_ENGINE } from './layout-engine';
import { BOX, LayoutResult, edgeId, layoutRequest, tableSize } from './layout.model';
import { TableSearch } from './table-search';

interface View {
  x: number;
  y: number;
  k: number;
}

const MIN_ZOOM = 0.08;
const MAX_ZOOM = 3;
const FIT_MARGIN = 24;
const KEY_PAN = 60;
const KEY_ZOOM = 1.25;
/** Below this zoom only table names are drawn; columns would be unreadable anyway. */
const NAMES_ONLY_ZOOM = 0.45;
/** Below this zoom column types are dropped. */
const NO_TYPES_ZOOM = 0.8;
/** Drawn around the viewport so tables do not pop in at the edges while panning. */
const CULL_MARGIN = 160;
/** Pointer travel that turns a click on a table into a drag. */
const DRAG_THRESHOLD = 4;
const MINIMAP = { width: 148, height: 96 } as const;

/** Glyphs for column roles, with the words screen readers and tooltips use. */
const ROLE_MARKS: readonly { role: ColumnRole; glyph: string; label: string }[] = [
  { role: 'filtered', glyph: '▽', label: $localize`:@@role.filtered:filtered` },
  { role: 'joined', glyph: '⇄', label: $localize`:@@role.joined:joined` },
  { role: 'grouped', glyph: '▦', label: $localize`:@@role.grouped:grouped` },
  { role: 'ordered', glyph: '↕', label: $localize`:@@role.ordered:ordered` },
  { role: 'aggregated', glyph: 'Σ', label: $localize`:@@role.aggregated:aggregated` },
];

type Gesture =
  | { kind: 'pan'; pointerX: number; pointerY: number; from: View; moved: boolean }
  | { kind: 'table'; id: string; pointerX: number; pointerY: number; origin: Point; moved: boolean }
  | { kind: 'minimap' };

interface TableItem {
  table: Table;
  box: Rect;
  hit: boolean;
  selected: boolean;
  columns: {
    name: string;
    type: string;
    y: number;
    key: boolean;
    used: boolean;
    marks: string;
    title: string;
  }[];
}

interface EdgeItem {
  index: number;
  id: string;
  d: string;
  end: Point;
  relation: Relation;
  hit: boolean;
  joined: boolean;
  inferred: boolean;
  selected: boolean;
}

@Component({
  selector: 'app-schema-diagram',
  imports: [TableSearch, Icon, MenuButton],
  templateUrl: './schema-diagram.html',
  styleUrl: './schema-diagram.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
  host: {
    '(document:keydown)': 'onDocumentKey($event)',
  },
})
export class SchemaDiagram {
  protected readonly session = inject(SessionStore);
  private readonly engine = inject(LAYOUT_ENGINE);
  private readonly svg = viewChild.required<ElementRef<SVGSVGElement>>('canvas');

  protected readonly box = BOX;
  protected readonly minimapSize = MINIMAP;
  protected readonly layout = signal<LayoutResult | null>(null);
  protected readonly layoutError = signal<string | null>(null);
  protected readonly view = signal<View>({ x: 0, y: 0, k: 1 });
  protected readonly size = signal({ width: 0, height: 0 });
  protected readonly searching = signal(false);
  /** The table being dragged and where it is now; saved when the drag ends. */
  private readonly drag = signal<{ id: string; at: Point } | null>(null);

  protected readonly transform = computed(() => {
    const { x, y, k } = this.view();
    return `translate(${x} ${y}) scale(${k})`;
  });

  protected readonly detail = computed(() => {
    const k = this.view().k;
    return k < NAMES_ONLY_ZOOM ? 'names' : k < NO_TYPES_ZOOM ? 'columns' : 'full';
  });

  protected readonly anyHighlighted = computed(() => this.session.highlighted().size > 0);

  /** Where each table is: dragged now, moved before, or laid out by ELK. */
  private readonly boxes = computed(() => {
    const schema = this.session.schema();
    const layout = this.layout();
    const boxes = new Map<string, Rect & { moved: boolean }>();
    if (!schema || !layout) {
      return boxes;
    }
    const saved = this.session.positions();
    const drag = this.drag();
    for (const table of schema.tables) {
      const size = tableSize(table);
      const dragged = drag?.id === table.id ? drag.at : undefined;
      const at = dragged ?? saved.get(table.id) ?? layout.nodes[table.id] ?? { x: 0, y: 0 };
      boxes.set(table.id, { ...at, ...size, moved: !!dragged || saved.has(table.id) });
    }
    return boxes;
  });

  private readonly items = computed<TableItem[]>(() => {
    const schema = this.session.schema();
    const boxes = this.boxes();
    if (!schema) {
      return [];
    }
    const highlighted = this.session.highlighted();
    const roles = this.session.columnRoles();
    const selected = this.session.selectedTable();
    const focus = this.session.focusedTables();
    return schema.tables.flatMap((table) => {
      const box = boxes.get(table.id);
      if (!box || (focus && !focus.has(table.id))) {
        return [];
      }
      const keys = new Set(table.primary_key);
      const used = roles.get(table.id);
      return [
        {
          table,
          box,
          hit: highlighted.has(table.id),
          selected: selected === table.id,
          columns: table.columns.map((column, i) => {
            const columnRoles = used?.get(column.name.toLowerCase());
            const marks = ROLE_MARKS.filter((m) => columnRoles?.has(m.role));
            return {
              name: column.name,
              type: column.data_type,
              y: BOX.header + i * BOX.row + 14,
              key: keys.has(column.name),
              used: !!columnRoles,
              marks: marks.map((m) => m.glyph).join(''),
              title: marks.map((m) => m.label).join(', '),
            };
          }),
        },
      ];
    });
  });

  /** What lies outside the viewport is not drawn: 300 tables would otherwise slow every pan. */
  private readonly viewport = computed<Rect>(() => {
    const { x, y, k } = this.view();
    const { width, height } = this.size();
    return {
      x: -x / k - CULL_MARGIN,
      y: -y / k - CULL_MARGIN,
      width: width / k + 2 * CULL_MARGIN,
      height: height / k + 2 * CULL_MARGIN,
    };
  });

  protected readonly visibleTables = computed(() => {
    const viewport = this.viewport();
    // Before the first measurement everything is drawn, so tests and first paint see the tables.
    if (this.size().width === 0) {
      return this.items();
    }
    return this.items().filter((item) => intersects(item.box, viewport));
  });

  protected readonly edges = computed<EdgeItem[]>(() => {
    const schema = this.session.schema();
    const layout = this.layout();
    if (!schema || !layout) {
      return [];
    }
    const boxes = this.boxes();
    const highlighted = this.session.highlighted();
    const joined = this.session.joinedRelations();
    const selected = this.session.selectedRelation();
    const focus = this.session.focusedTables();
    const visible = new Set(this.visibleTables().map((t) => t.table.id));
    return schema.relations.flatMap((relation, index) => {
      const from = boxes.get(relation.from_table);
      const to = boxes.get(relation.to_table);
      if (!from || !to || !(visible.has(relation.from_table) || visible.has(relation.to_table))) {
        return [];
      }
      if (focus && !(focus.has(relation.from_table) && focus.has(relation.to_table))) {
        return [];
      }
      const elk = layout.edges[edgeId(index)];
      const points = !from.moved && !to.moved && elk?.length ? elk : route(from, to);
      return [
        {
          index,
          id: edgeId(index),
          d: pathData(points),
          end: points[points.length - 1],
          relation,
          hit: highlighted.has(relation.from_table) && highlighted.has(relation.to_table),
          joined: joined.has(index),
          inferred: relation.source === 'inferred',
          selected: selected === index,
        },
      ];
    });
  });

  /** Joins the query makes where no relation exists, drawn straight between the tables. */
  protected readonly looseEdges = computed(() => {
    const boxes = this.boxes();
    return this.session.looseJoins().flatMap((join) => {
      const from = boxes.get(join.from);
      const to = boxes.get(join.to);
      if (!from || !to) {
        return [];
      }
      const a = center(from);
      const b = center(to);
      return [{ id: `${join.from}>${join.to}`, d: `M${a.x} ${a.y} L${b.x} ${b.y}` }];
    });
  });

  protected readonly selectedRelation = computed(() => {
    const index = this.session.selectedRelation();
    const schema = this.session.schema();
    return index === null || !schema ? null : (schema.relations[index] ?? null);
  });

  protected readonly selectedTable = computed(() => {
    const id = this.session.selectedTable();
    return id ? (this.session.schema()?.tables.find((t) => t.id === id) ?? null) : null;
  });

  protected readonly minimap = computed(() => {
    const all = [...this.boxes().values()];
    const world = bounds(all);
    if (world.width === 0 || world.height === 0) {
      return null;
    }
    const scale = Math.min(MINIMAP.width / world.width, MINIMAP.height / world.height);
    const { x, y, k } = this.view();
    const { width, height } = this.size();
    // With the whole schema in view the map shows nothing new and only covers tables.
    const seen = { x: -x / k, y: -y / k, width: width / k, height: height / k };
    if (
      seen.x <= world.x &&
      seen.y <= world.y &&
      seen.x + seen.width >= world.x + world.width &&
      seen.y + seen.height >= world.y + world.height
    ) {
      return null;
    }
    const project = (r: Rect): Rect => ({
      x: (r.x - world.x) * scale,
      y: (r.y - world.y) * scale,
      width: Math.max(r.width * scale, 1),
      height: Math.max(r.height * scale, 1),
    });
    return {
      world,
      scale,
      tables: all.map(project),
      viewport: project(seen),
    };
  });

  /** Read by screen readers, which cannot see the highlight. */
  protected readonly announcement = computed(() =>
    this.items()
      .filter((t) => t.hit)
      .map((t) => t.table.name)
      .join(', '),
  );

  private layoutSeq = 0;
  /** Until the user pans or zooms, the view keeps fitting the diagram as panels settle. */
  private viewTouched = false;
  private gesture: Gesture | null = null;
  private pendingFrame: number | null = null;
  private pendingView: View | null = null;

  constructor() {
    inject(UiCommands).register(
      {
        'diagram.find': () => this.searching.set(true),
        'diagram.fit': () => this.fit(),
        'diagram.resetLayout': () => this.resetLayout(),
        'diagram.png': () => this.exportAs('png'),
        'diagram.mermaid': () => this.exportAs('mermaid'),
        'diagram.drawio': () => this.exportAs('drawio'),
      },
      inject(DestroyRef),
    );
    effect(() => {
      const schema = this.session.schema();
      if (schema) {
        untracked(() => void this.runLayout(schema));
      } else {
        untracked(() => this.layout.set(null));
      }
    });

    const destroyRef = inject(DestroyRef);
    afterNextRender(() => {
      const element = this.svg().nativeElement;
      const observer = new ResizeObserver(([entry]) => {
        const { width, height } = entry.contentRect;
        this.size.set({ width, height });
        if (!this.viewTouched) {
          this.fit();
        }
      });
      observer.observe(element);
      destroyRef.onDestroy(() => {
        observer.disconnect();
        if (this.pendingFrame !== null) {
          cancelAnimationFrame(this.pendingFrame);
        }
      });
    });
  }

  // Pointer handling: the svg receives every move and release, whatever started the gesture.

  protected onBackgroundDown(event: PointerEvent): void {
    if (event.button !== 0) {
      return;
    }
    this.capture(event);
    this.gesture = {
      kind: 'pan',
      pointerX: event.clientX,
      pointerY: event.clientY,
      from: this.view(),
      moved: false,
    };
  }

  protected onTableDown(event: PointerEvent, item: TableItem): void {
    if (event.button !== 0) {
      return;
    }
    event.stopPropagation();
    this.capture(event);
    this.gesture = {
      kind: 'table',
      id: item.table.id,
      pointerX: event.clientX,
      pointerY: event.clientY,
      origin: { x: item.box.x, y: item.box.y },
      moved: false,
    };
  }

  protected onMinimapDown(event: PointerEvent): void {
    event.stopPropagation();
    this.capture(event);
    this.gesture = { kind: 'minimap' };
    this.minimapJump(event);
  }

  protected onPointerMove(event: PointerEvent): void {
    const gesture = this.gesture;
    if (!gesture) {
      return;
    }
    if (gesture.kind === 'minimap') {
      this.minimapJump(event);
      return;
    }
    const dx = event.clientX - gesture.pointerX;
    const dy = event.clientY - gesture.pointerY;
    if (!gesture.moved && Math.hypot(dx, dy) < DRAG_THRESHOLD) {
      return;
    }
    gesture.moved = true;
    if (gesture.kind === 'pan') {
      this.viewTouched = true;
      this.scheduleView({ ...gesture.from, x: gesture.from.x + dx, y: gesture.from.y + dy });
    } else {
      const k = this.view().k;
      this.drag.set({
        id: gesture.id,
        at: { x: Math.round(gesture.origin.x + dx / k), y: Math.round(gesture.origin.y + dy / k) },
      });
    }
  }

  protected onPointerUp(): void {
    const gesture = this.gesture;
    this.gesture = null;
    if (!gesture || gesture.kind === 'minimap') {
      return;
    }
    if (gesture.kind === 'pan') {
      if (!gesture.moved) {
        this.session.selectedTable.set(null);
        this.session.selectedRelation.set(null);
      }
      return;
    }
    const drag = this.drag();
    if (gesture.moved && drag) {
      this.session.moveTable(drag.id, drag.at);
      this.drag.set(null);
    } else {
      this.toggleTable(gesture.id);
    }
  }

  protected onWheel(event: WheelEvent): void {
    event.preventDefault();
    this.viewTouched = true;
    const rect = this.svg().nativeElement.getBoundingClientRect();
    this.zoomAt(
      event.clientX - rect.left,
      event.clientY - rect.top,
      Math.exp(-event.deltaY * 0.0015),
    );
  }

  protected onColumnDown(event: PointerEvent): void {
    // A click on a column inserts it; it must not start dragging the table.
    event.stopPropagation();
  }

  protected insertColumn(item: TableItem, column: string): void {
    const use = this.session.footprint()?.tables.find((t) => t.table_id === item.table.id);
    const qualifier = use?.alias ?? use?.name ?? item.table.name;
    this.session.insert(`${qualifier}.${column}`);
  }

  protected onEdgeDown(event: PointerEvent, index: number): void {
    event.stopPropagation();
    this.session.selectedRelation.set(index);
    this.session.selectedTable.set(null);
  }

  protected hover(id: string | null): void {
    this.session.hoveredTable.set(id);
  }

  protected decide(decision: Decision): void {
    const index = this.session.selectedRelation();
    if (index !== null) {
      void this.session.decideRelation(index, decision);
    }
  }

  protected insertJoin(relation: Relation): void {
    const schema = this.session.schema();
    const to = schema?.tables.find((t) => t.id === relation.to_table);
    const from = schema?.tables.find((t) => t.id === relation.from_table);
    if (!to || !from) {
      return;
    }
    const condition = relation.from_columns
      .map((column, i) => `${to.name}.${relation.to_columns[i]} = ${from.name}.${column}`)
      .join(' AND ');
    this.session.insert(`JOIN ${to.name} ON ${condition}`);
  }

  protected onKeyDown(event: KeyboardEvent): void {
    const { width, height } = this.size();
    const pan = (dx: number, dy: number) =>
      this.view.update((v) => ({ ...v, x: v.x + dx, y: v.y + dy }));
    const actions: Record<string, () => void> = {
      '+': () => this.zoomAt(width / 2, height / 2, KEY_ZOOM),
      '=': () => this.zoomAt(width / 2, height / 2, KEY_ZOOM),
      '-': () => this.zoomAt(width / 2, height / 2, 1 / KEY_ZOOM),
      '0': () => this.fit(),
      ArrowLeft: () => pan(KEY_PAN, 0),
      ArrowRight: () => pan(-KEY_PAN, 0),
      ArrowUp: () => pan(0, KEY_PAN),
      ArrowDown: () => pan(0, -KEY_PAN),
    };
    const action = actions[event.key];
    if (action) {
      event.preventDefault();
      this.viewTouched = event.key !== '0';
      action();
    }
  }

  protected onDocumentKey(event: KeyboardEvent): void {
    if (
      (event.ctrlKey || event.metaKey) &&
      event.key.toLowerCase() === 'k' &&
      this.session.schema()
    ) {
      event.preventDefault();
      this.searching.set(true);
    }
  }

  protected found(id: string): void {
    this.searching.set(false);
    this.session.selectedTable.set(id);
    this.centerOn(id);
  }

  protected setFocus(depth: 0 | 1 | 2): void {
    this.session.focusDepth.set(depth);
    // The visible set changed; frame what is left.
    queueMicrotask(() => this.fit());
  }

  protected readonly exportLabel = $localize`:@@diagram.exportMenu:Export`;
  protected readonly exportEntries: MenuEntry[] = [
    {
      kind: 'action',
      label: $localize`:@@diagram.exportPng:PNG image...`,
      run: () => this.exportAs('png'),
    },
    {
      kind: 'action',
      label: $localize`:@@diagram.exportMermaid:Mermaid ER diagram...`,
      run: () => this.exportAs('mermaid'),
    },
    {
      kind: 'action',
      label: $localize`:@@diagram.exportDrawio:draw.io diagram...`,
      run: () => this.exportAs('drawio'),
    },
  ];

  /** What the last export did, for a moment next to the buttons. */
  protected readonly exportMessage = signal<string | null>(null);
  private readonly commands = inject(COMMANDS);

  /** The whole schema, every table where it is now, saved where the user picks. */
  protected async exportAs(format: 'png' | 'mermaid' | 'drawio'): Promise<void> {
    const schema = this.session.schema();
    if (!schema) {
      return;
    }
    const boxes = this.boxes();
    const base = (this.session.database()?.name ?? 'schema').replace(/\.[^.]+$/, '');
    try {
      let bytes: Uint8Array;
      let name: string;
      if (format === 'png') {
        const { svg, width, height } = toSvg(schema, boxes);
        bytes = await svgToPng(svg, width, height);
        name = `${base}.png`;
      } else {
        const text = format === 'mermaid' ? toMermaid(schema) : toDrawio(schema, boxes);
        bytes = new TextEncoder().encode(text);
        name = `${base}.${format === 'mermaid' ? 'mmd' : 'drawio'}`;
      }
      const saved = await this.commands.saveExport([...bytes], name);
      this.exportMessage.set(saved ? $localize`:@@diagram.exported:Saved.` : null);
    } catch (error) {
      this.exportMessage.set(errorMessage(error));
    }
    setTimeout(() => this.exportMessage.set(null), 3000);
  }

  protected async resetLayout(): Promise<void> {
    await this.session.resetLayout();
    this.fit();
  }

  protected fit(): void {
    const items = this.items();
    const { width, height } = this.size();
    if (!items.length || width === 0 || height === 0) {
      return;
    }
    const world = bounds(items.map((i) => i.box));
    const k = clamp(
      Math.min(
        (width - 2 * FIT_MARGIN) / Math.max(world.width, 1),
        (height - 2 * FIT_MARGIN) / Math.max(world.height, 1),
        1.2,
      ),
      MIN_ZOOM,
      MAX_ZOOM,
    );
    this.view.set({
      k,
      x: (width - world.width * k) / 2 - world.x * k,
      y: (height - world.height * k) / 2 - world.y * k,
    });
  }

  protected relationLabel(relation: Relation): string {
    const name = (id: string) => this.session.schema()?.tables.find((t) => t.id === id)?.name ?? id;
    return `${name(relation.from_table)}.${relation.from_columns.join(', ')} → ${name(relation.to_table)}.${relation.to_columns.join(', ')}`;
  }

  private toggleTable(id: string): void {
    const current = this.session.selectedTable();
    this.session.selectedTable.set(current === id ? null : id);
    this.session.selectedRelation.set(null);
  }

  private centerOn(id: string): void {
    const box = this.boxes().get(id);
    if (!box) {
      return;
    }
    const { width, height } = this.size();
    const k = Math.max(this.view().k, 0.9);
    const c = center(box);
    this.view.set({ k, x: width / 2 - c.x * k, y: height / 2 - c.y * k });
  }

  private minimapJump(event: PointerEvent): void {
    const map = this.minimap();
    const target = event.currentTarget instanceof Element ? event.currentTarget : null;
    const rect = (target?.closest('.minimap') ?? target)?.getBoundingClientRect();
    if (!map || !rect) {
      return;
    }
    const worldX = map.world.x + (event.clientX - rect.left) / map.scale;
    const worldY = map.world.y + (event.clientY - rect.top) / map.scale;
    const { width, height } = this.size();
    const k = this.view().k;
    this.scheduleView({ k, x: width / 2 - worldX * k, y: height / 2 - worldY * k });
  }

  private zoomAt(px: number, py: number, factor: number): void {
    this.view.update((v) => {
      const k = clamp(v.k * factor, MIN_ZOOM, MAX_ZOOM);
      // Keep the point under the cursor fixed while the scale changes.
      const ratio = k / v.k;
      return { k, x: px - (px - v.x) * ratio, y: py - (py - v.y) * ratio };
    });
  }

  /** Pointer events can outpace the screen; one view update per frame is enough. */
  private scheduleView(view: View): void {
    this.pendingView = view;
    if (this.pendingFrame === null) {
      this.pendingFrame = requestAnimationFrame(() => {
        this.pendingFrame = null;
        if (this.pendingView) {
          this.view.set(this.pendingView);
          this.pendingView = null;
        }
      });
    }
  }

  private capture(event: PointerEvent): void {
    this.svg().nativeElement.setPointerCapture?.(event.pointerId);
  }

  private async runLayout(schema: Schema): Promise<void> {
    const seq = ++this.layoutSeq;
    try {
      const result = await this.engine.layout(layoutRequest(schema));
      if (seq === this.layoutSeq) {
        this.layout.set(result);
        this.layoutError.set(null);
        if (!this.viewTouched) {
          this.fit();
        }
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

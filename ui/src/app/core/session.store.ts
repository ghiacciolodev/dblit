import { Injectable, OnDestroy, computed, inject, signal } from '@angular/core';

import { unknownHostFingerprint } from './connections.store';
import { COMMANDS } from './ipc/commands';
import {
  ColumnRole,
  Decision,
  HistoryEntry,
  ImportOptions,
  OpenedDatabase,
  QueryFootprint,
  QueryResult,
  RecentSource,
  Schema,
  errorCode,
  errorMessage,
  relationKey,
} from './ipc/types';

/** Short enough to feel immediate, long enough to skip most intermediate keystrokes. */
export const ANALYZE_DEBOUNCE_MS = 75;

export interface Point {
  x: number;
  y: number;
}

/** A join the query makes between two tables that no known relation connects. */
export interface LooseJoin {
  from: string;
  to: string;
}

@Injectable({ providedIn: 'root' })
export class SessionStore implements OnDestroy {
  private readonly commands = inject(COMMANDS);

  readonly database = signal<OpenedDatabase | null>(null);
  readonly schema = signal<Schema | null>(null);
  /** Positions the user set by dragging; they win over the automatic layout. */
  readonly positions = signal<ReadonlyMap<string, Point>>(new Map());
  readonly recent = signal<RecentSource[]>([]);
  readonly opening = signal(false);
  readonly error = signal<string | null>(null);

  readonly query = signal('');
  readonly footprint = signal<QueryFootprint | null>(null);

  readonly running = signal(false);
  readonly result = signal<QueryResult | null>(null);
  readonly runError = signal<{ code: string | null; message: string } | null>(null);
  readonly history = signal<HistoryEntry[]>([]);

  readonly hoveredTable = signal<string | null>(null);
  readonly selectedTable = signal<string | null>(null);
  readonly selectedRelation = signal<number | null>(null);
  /** 0 shows every table; 1 or 2 shows the selected table and its neighbours that far away. */
  readonly focusDepth = signal<0 | 1 | 2>(0);

  /** Tables the assistant chose for the question it is working on. */
  readonly suggestedTables = signal<ReadonlySet<string>>(new Set());

  readonly highlighted = computed(
    () =>
      new Set([
        ...this.suggestedTables(),
        ...(this.footprint()?.tables ?? [])
          .map((use) => use.table_id)
          .filter((id): id is string => id !== null),
      ]),
  );

  /** A partial footprint comes from the token scan of a query that does not parse yet. */
  readonly partial = computed(() => this.footprint()?.complete === false);

  /** For each table, the roles each of its columns plays in the query. */
  readonly columnRoles = computed(() => {
    const roles = new Map<string, Map<string, Set<ColumnRole>>>();
    for (const use of this.footprint()?.columns ?? []) {
      let table = roles.get(use.table_id);
      if (!table) {
        table = new Map();
        roles.set(use.table_id, table);
      }
      const key = use.column.toLowerCase();
      table.set(key, (table.get(key) ?? new Set()).add(use.role));
    }
    return roles as ReadonlyMap<string, ReadonlyMap<string, ReadonlySet<ColumnRole>>>;
  });

  readonly joinedRelations = computed(
    () =>
      new Set(
        (this.footprint()?.joins ?? [])
          .map((j) => j.relation)
          .filter((r): r is number => r !== null),
      ),
  );

  readonly looseJoins = computed<LooseJoin[]>(() => {
    const seen = new Set<string>();
    const out: LooseJoin[] = [];
    for (const join of this.footprint()?.joins ?? []) {
      const key = `${join.left.table_id}>${join.right.table_id}`;
      if (join.relation === null && join.left.table_id !== join.right.table_id && !seen.has(key)) {
        seen.add(key);
        out.push({ from: join.left.table_id, to: join.right.table_id });
      }
    }
    return out;
  });

  /** Tables shown in focus mode, or null when every table is visible. */
  readonly focusedTables = computed<ReadonlySet<string> | null>(() => {
    const depth = this.focusDepth();
    const start = this.selectedTable();
    const schema = this.schema();
    if (depth === 0 || !start || !schema) {
      return null;
    }
    const visible = new Set([start]);
    let frontier = [start];
    for (let step = 0; step < depth; step++) {
      const next: string[] = [];
      for (const relation of schema.relations) {
        for (const [a, b] of [
          [relation.from_table, relation.to_table],
          [relation.to_table, relation.from_table],
        ]) {
          if (frontier.includes(a) && !visible.has(b)) {
            visible.add(b);
            next.push(b);
          }
        }
      }
      frontier = next;
    }
    return visible;
  });

  private timer: ReturnType<typeof setTimeout> | undefined;
  /** Responses can arrive out of order; only the latest request may update the footprint. */
  private requestSeq = 0;
  private inserter: ((text: string) => void) | null = null;
  private replacer: ((text: string) => void) | null = null;

  /** Picks up a database opened before the interface loaded (command line, reload). */
  async restore(): Promise<void> {
    try {
      const opened = await this.commands.currentDatabase();
      if (opened) {
        this.adopt(opened);
      }
      this.recent.set(await this.commands.recentSources());
    } catch (error) {
      this.error.set(errorMessage(error));
    }
  }

  async open(): Promise<void> {
    await this.opened(() => this.commands.openDatabase());
  }

  /** Imports the file picked for import and opens the new database; false when it failed. */
  async importFile(options: ImportOptions): Promise<boolean> {
    await this.opened(() => this.commands.importFile(options));
    return this.error() === null;
  }

  async openRecent(source: string): Promise<void> {
    await this.opened(() => this.commands.openRecent(source));
  }

  async openConnection(id: string): Promise<void> {
    await this.opened(() => this.commands.openConnection(id));
  }

  /** An SSH bastion key the last connection found unknown, with the connection to retry. */
  readonly unknownHost = signal<{ fingerprint: string; retry: () => Promise<void> } | null>(null);

  /** Records the bastion key the user compared, then connects again. */
  async trustAndRetry(): Promise<void> {
    const pending = this.unknownHost();
    if (!pending) {
      return;
    }
    this.unknownHost.set(null);
    try {
      await this.commands.trustHostKey(pending.fingerprint);
    } catch (error) {
      this.error.set(errorMessage(error));
      return;
    }
    this.error.set(null);
    await pending.retry();
  }

  async close(): Promise<void> {
    await this.commands.closeDatabase();
    this.database.set(null);
    this.schema.set(null);
    this.footprint.set(null);
    this.result.set(null);
    this.recent.set(await this.commands.recentSources());
  }

  setQuery(text: string): void {
    this.query.set(text);
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.analyze(), ANALYZE_DEBOUNCE_MS);
  }

  /** Runs the query; `confirmCost` after the user agreed to one the server expects to be heavy. */
  async run(confirmCost = false): Promise<void> {
    if (!this.database() || this.running()) {
      return;
    }
    this.running.set(true);
    this.runError.set(null);
    try {
      this.result.set(await this.commands.runQuery(this.query(), confirmCost));
    } catch (error) {
      this.runError.set({ code: errorCode(error), message: errorMessage(error) });
    } finally {
      this.running.set(false);
      void this.loadHistory();
    }
  }

  async cancel(): Promise<void> {
    await this.commands.cancelQuery();
  }

  /** Empties the results panel; the query and the history stay. */
  clearResults(): void {
    this.result.set(null);
    this.runError.set(null);
  }

  /** Empties the editor through an edit, so Ctrl+Z brings the query back. */
  clearQuery(): void {
    this.replaceQuery('');
  }

  /** Shows the result of a query run elsewhere, such as by the assistant. */
  showResult(result: QueryResult): void {
    this.result.set(result);
    this.runError.set(null);
  }

  async format(): Promise<void> {
    try {
      const formatted = await this.commands.formatQuery(this.query());
      this.replaceQuery(formatted);
    } catch (error) {
      this.runError.set({ code: errorCode(error), message: errorMessage(error) });
    }
  }

  async loadHistory(): Promise<void> {
    if (!this.database()) {
      return;
    }
    try {
      this.history.set(await this.commands.queryHistory());
    } catch {
      // History is a convenience; a failed read leaves the previous list in place.
    }
  }

  /** Replaces the whole query, as when picking an entry from the history. */
  replaceQuery(text: string): void {
    this.replacer?.(text);
    this.setQuery(text);
  }

  /** Inserts text at the editor cursor; the editor registers how. */
  insert(text: string): void {
    this.inserter?.(text);
  }

  registerEditor(insert: (text: string) => void, replace: (text: string) => void): void {
    this.inserter = insert;
    this.replacer = replace;
  }

  unregisterEditor(): void {
    this.inserter = null;
    this.replacer = null;
  }

  moveTable(tableId: string, at: Point): void {
    const next = new Map(this.positions());
    next.set(tableId, at);
    this.positions.set(next);
    void this.commands
      .saveTablePosition({ table_id: tableId, x: at.x, y: at.y })
      .catch((error: unknown) => this.error.set(errorMessage(error)));
  }

  async resetLayout(): Promise<void> {
    await this.commands.resetLayout();
    this.positions.set(new Map());
  }

  async decideRelation(index: number, decision: Decision): Promise<void> {
    const relation = this.schema()?.relations[index];
    if (!relation) {
      return;
    }
    try {
      const updated = await this.commands.decideRelation(relationKey(relation), decision);
      this.schema.set(updated);
      this.selectedRelation.set(null);
      // Relation indexes changed; the footprint must be recomputed against the new list.
      this.setQuery(this.query());
    } catch (error) {
      this.error.set(errorMessage(error));
    }
  }

  ngOnDestroy(): void {
    clearTimeout(this.timer);
  }

  private async opened(open: () => Promise<OpenedDatabase | null>): Promise<void> {
    this.opening.set(true);
    this.error.set(null);
    try {
      const opened = await open();
      if (opened) {
        this.adopt(opened);
      }
    } catch (error) {
      this.error.set(errorMessage(error));
      const fingerprint = unknownHostFingerprint(error);
      this.unknownHost.set(fingerprint ? { fingerprint, retry: () => this.opened(open) } : null);
    } finally {
      this.opening.set(false);
    }
  }

  private adopt(opened: OpenedDatabase): void {
    this.database.set(opened);
    this.schema.set(opened.schema);
    this.positions.set(
      new Map(opened.positions.map((p) => [p.table_id, { x: p.x ?? 0, y: p.y ?? 0 }])),
    );
    this.footprint.set(null);
    this.result.set(null);
    this.runError.set(null);
    this.selectedTable.set(null);
    this.selectedRelation.set(null);
    this.focusDepth.set(0);
    this.setQuery(this.query());
    void this.loadHistory();
  }

  private async analyze(): Promise<void> {
    if (!this.database()) {
      return;
    }
    const seq = ++this.requestSeq;
    try {
      const footprint = await this.commands.analyzeQuery(this.query());
      if (seq === this.requestSeq) {
        this.footprint.set(footprint);
      }
    } catch (error) {
      if (seq === this.requestSeq) {
        this.error.set(errorMessage(error));
      }
    }
  }
}

import { Injectable, OnDestroy, computed, inject, signal } from '@angular/core';

import { COMMANDS } from './ipc/commands';
import { OpenedDatabase, QueryFootprint, errorMessage } from './ipc/types';

/** Short enough to feel immediate, long enough to skip most intermediate keystrokes. */
export const ANALYZE_DEBOUNCE_MS = 75;

@Injectable({ providedIn: 'root' })
export class SessionStore implements OnDestroy {
  private readonly commands = inject(COMMANDS);

  readonly database = signal<OpenedDatabase | null>(null);
  readonly opening = signal(false);
  readonly error = signal<string | null>(null);
  readonly query = signal('');
  readonly footprint = signal<QueryFootprint | null>(null);

  readonly schema = computed(() => this.database()?.schema ?? null);
  readonly highlighted = computed(
    () =>
      new Set(
        (this.footprint()?.tables ?? [])
          .map((use) => use.table_id)
          .filter((id): id is string => id !== null),
      ),
  );
  /** A partial footprint comes from the token scan of a query that does not parse yet. */
  readonly partial = computed(() => this.footprint()?.complete === false);

  private timer: ReturnType<typeof setTimeout> | undefined;
  /** Responses can arrive out of order; only the latest request may update the footprint. */
  private requestSeq = 0;

  async open(): Promise<void> {
    this.opening.set(true);
    this.error.set(null);
    try {
      const opened = await this.commands.openDatabase();
      if (opened) {
        this.database.set(opened);
        this.footprint.set(null);
        this.scheduleAnalysis();
      }
    } catch (error) {
      this.error.set(errorMessage(error));
    } finally {
      this.opening.set(false);
    }
  }

  async close(): Promise<void> {
    await this.commands.closeDatabase();
    this.database.set(null);
    this.footprint.set(null);
  }

  setQuery(text: string): void {
    this.query.set(text);
    this.scheduleAnalysis();
  }

  ngOnDestroy(): void {
    clearTimeout(this.timer);
  }

  private scheduleAnalysis(): void {
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.analyze(), ANALYZE_DEBOUNCE_MS);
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

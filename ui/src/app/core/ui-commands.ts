import { DestroyRef, Injectable, computed, signal } from '@angular/core';

/** Actions that belong to a component but are also offered by the menu bar. */
export type UiCommand =
  | 'diagram.find'
  | 'diagram.fit'
  | 'diagram.resetLayout'
  | 'diagram.png'
  | 'diagram.mermaid'
  | 'diagram.drawio'
  | 'results.copy'
  | 'results.csv'
  | 'start.import'
  | 'start.newConnection';

/**
 * The menu bar and the panels offer the same actions. The component that can do one registers it
 * here while it is on screen, and the menu shows it as available only then: a menu never calls
 * into a component that is not there.
 */
@Injectable({ providedIn: 'root' })
export class UiCommands {
  private readonly handlers = signal<ReadonlyMap<UiCommand, () => unknown>>(new Map());

  /**
   * Asked for from the menu while no start screen is shown (a database is open): the database
   * closes and the start screen opens on it.
   */
  readonly pendingStart = signal<'import' | 'newConnection' | null>(null);

  readonly available = computed(() => new Set(this.handlers().keys()));

  /** Registers handlers until `destroyRef` is destroyed. */
  register(handlers: Partial<Record<UiCommand, () => unknown>>, destroyRef: DestroyRef): void {
    const entries = Object.entries(handlers) as [UiCommand, () => unknown][];
    this.handlers.update((current) => {
      const next = new Map(current);
      for (const [id, handler] of entries) {
        next.set(id, handler);
      }
      return next;
    });
    destroyRef.onDestroy(() =>
      this.handlers.update((current) => {
        const next = new Map(current);
        for (const [id, handler] of entries) {
          // A newer component may have taken the id over in the meantime.
          if (next.get(id) === handler) {
            next.delete(id);
          }
        }
        return next;
      }),
    );
  }

  run(id: UiCommand): void {
    this.handlers().get(id)?.();
  }
}

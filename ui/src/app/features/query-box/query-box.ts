import { ChangeDetectionStrategy, Component, computed, inject } from '@angular/core';

import { SessionStore } from '../../core/session.store';

/**
 * A plain text area until the CodeMirror editor arrives: enough to drive the highlight and show
 * what the analysis found.
 */
@Component({
  selector: 'app-query-box',
  templateUrl: './query-box.html',
  styleUrl: './query-box.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class QueryBox {
  protected readonly session = inject(SessionStore);

  protected readonly unknown = computed(() =>
    (this.session.footprint()?.diagnostics ?? []).filter((d) => d.kind === 'unknown_table'),
  );
  protected readonly syntax = computed(
    () => this.session.footprint()?.diagnostics.find((d) => d.kind === 'syntax') ?? null,
  );
  protected readonly used = computed(() => this.session.highlighted().size);

  protected onInput(event: Event): void {
    this.session.setQuery((event.target as HTMLTextAreaElement).value);
  }
}

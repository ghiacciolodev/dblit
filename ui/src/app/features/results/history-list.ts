import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, inject } from '@angular/core';

import { SessionStore } from '../../core/session.store';

@Component({
  selector: 'app-history-list',
  imports: [DatePipe],
  template: `
    @if (session.history().length === 0) {
      <p class="note" i18n="@@history.empty">Queries you run on this database appear here.</p>
    } @else {
      <ul class="entries">
        @for (entry of session.history(); track entry.id) {
          <li>
            <button type="button" class="entry" (click)="session.replaceQuery(entry.sql)">
              <span class="meta">
                {{ entry.ran_at ?? 0 | date: 'short' }}
                @if (entry.error) {
                  <span class="failed" i18n="@@history.failed">failed</span>
                } @else {
                  <span i18n="@@history.rows">{entry.row_count ?? 0, plural,
                    =1 {1 row}
                    other {{{ entry.row_count ?? 0 }} rows}
                  }</span>
                  · {{ entry.elapsed_ms }} ms
                }
              </span>
              <code>{{ entry.sql }}</code>
            </button>
          </li>
        }
      </ul>
    }
  `,
  styles: `
    :host {
      display: block;
      overflow: auto;
      min-height: 0;
    }
    .note {
      margin: 0;
      padding: 0.5rem 0.75rem;
      color: var(--text-muted);
    }
    .entries {
      margin: 0;
      padding: 0;
      list-style: none;
    }
    .entry {
      display: grid;
      justify-items: start;
      width: 100%;
      gap: 0.15rem;
      padding: 0.45rem 0.75rem;
      border: 0;
      border-bottom: 1px solid var(--border-soft);
      border-radius: 0;
      background: none;
      box-shadow: none;
      font-weight: 400;
      text-align: left;
    }
    .entry:hover:not(:disabled) {
      background: var(--hover);
    }
    .meta {
      color: var(--text-muted);
      font-size: 0.92em;
    }
    code {
      max-width: 100%;
    }
    .failed {
      color: var(--danger);
    }
    code {
      overflow: hidden;
      white-space: nowrap;
      text-overflow: ellipsis;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class HistoryList {
  protected readonly session = inject(SessionStore);
}

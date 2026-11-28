import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';

import { AssistantStore } from '../../core/assistant.store';
import { SessionStore } from '../../core/session.store';

/**
 * Notes on tables and columns, written by the user for the assistant: what a code means
 * ("4 = cancelled"), which date column counts, what a table holds. The database cannot say these
 * things itself, and a small model cannot guess them.
 */
@Component({
  selector: 'app-notes-editor',
  template: `
    <label class="pick">
      <span i18n="@@notes.table">Table</span>
      <select [value]="tableId()" (change)="picked.set($any($event.target).value)">
        @for (table of tables(); track table.id) {
          <option [value]="table.id">
            {{ table.name }}{{ countFor(table.id) > 0 ? ' (' + countFor(table.id) + ')' : '' }}
          </option>
        }
      </select>
    </label>
    @if (table(); as table) {
      <label class="field">
        <span i18n="@@notes.aboutTable">About the table</span>
        <textarea
          rows="2"
          [value]="assistant.note(table.id, null)"
          (change)="save(table.id, null, $event)"
          [placeholder]="assistant.description(table.id, null) || tablePlaceholder"
        ></textarea>
      </label>
      @for (column of table.columns; track column.name) {
        <label class="field">
          <span
            ><code>{{ column.name }}</code> <span class="type">{{ column.data_type }}</span></span
          >
          <input
            type="text"
            [value]="assistant.note(table.id, column.name)"
            (change)="save(table.id, column.name, $event)"
            [placeholder]="assistant.description(table.id, column.name) || columnPlaceholder"
            [title]="
              assistant.description(table.id, column.name)
                ? describedTitle + assistant.description(table.id, column.name)
                : ''
            "
          />
        </label>
      }
    }
  `,
  styles: `
    :host {
      display: grid;
      gap: 0.5rem;
    }
    .pick,
    .field {
      display: grid;
      gap: 0.125rem;
      font-size: 0.8125rem;
    }
    .type {
      color: var(--text-muted);
    }
    select,
    input,
    textarea {
      font: inherit;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class NotesEditor {
  protected readonly assistant = inject(AssistantStore);
  private readonly session = inject(SessionStore);

  protected readonly tables = computed(() =>
    (this.session.schema()?.tables ?? []).filter((t) => t.kind === 'table'),
  );
  protected readonly picked = signal<string | null>(null);
  protected readonly tablePlaceholder = $localize`:@@notes.tablePlaceholder:What one row is, which rows count`;
  protected readonly columnPlaceholder = $localize`:@@notes.columnPlaceholder:e.g. 1 = new, 2 = paid, 4 = cancelled`;
  /** A grey text in an empty field is what the model wrote; a note replaces it. */
  protected readonly describedTitle = $localize`:@@notes.described:Written by the model, used until you write a note: `;
  /** The picked table, or the first one: there is always something to edit. */
  protected readonly tableId = computed(() => this.picked() ?? this.tables()[0]?.id ?? '');
  protected readonly table = computed(() => this.tables().find((t) => t.id === this.tableId()));

  protected countFor(tableId: string): number {
    return this.assistant.notes().filter((n) => n.table_id === tableId).length;
  }

  protected save(tableId: string, column: string | null, event: Event): void {
    const text = (event.target as HTMLInputElement | HTMLTextAreaElement).value;
    void this.assistant.saveNote(tableId, column, text);
  }
}

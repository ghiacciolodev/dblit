import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  input,
  output,
  signal,
} from '@angular/core';

import { COMMANDS } from '../../core/ipc/commands';
import { Cell, ImportOptions, ImportPreview, errorMessage } from '../../core/ipc/types';
import { SessionStore } from '../../core/session.store';

/**
 * The preview of a file to import, with what dblit guessed about it: separator, header, sheet,
 * table name, column types. Changing one reads the file again; Import creates the database and
 * opens it read-only.
 */
@Component({
  selector: 'app-import-form',
  template: `
    @if (shown(); as p) {
      <form class="card" (submit)="$event.preventDefault(); run()">
        <h2 i18n="@@import.title">Import a file</h2>
        <div class="options">
          <label>
            <span i18n="@@import.table">Table</span>
            <input
              type="text"
              [value]="table()"
              (change)="tableDraft.set($any($event.target).value)"
            />
          </label>
          @if (p.kind === 'csv') {
            <label>
              <span i18n="@@import.delimiter">Separator</span>
              <select
                [value]="delimiterValue(p)"
                (change)="setDelimiter($any($event.target).value)"
              >
                <option value="," i18n="@@import.comma">comma</option>
                <option value=";" i18n="@@import.semicolon">semicolon</option>
                <option value="tab" i18n="@@import.tab">tab</option>
                <option value="|">|</option>
              </select>
            </label>
          }
          @if (p.kind !== 'parquet') {
            <label class="check">
              <input
                type="checkbox"
                [checked]="p.header"
                (change)="setHeader($any($event.target).checked)"
              />
              <span i18n="@@import.header">First row has the column names</span>
            </label>
          }
          @if (p.sheets.length > 1) {
            <label>
              <span i18n="@@import.sheet">Sheet</span>
              <select [value]="p.sheet ?? ''" (change)="setSheet($any($event.target).value)">
                @for (sheet of p.sheets; track sheet) {
                  <option [value]="sheet">{{ sheet }}</option>
                }
              </select>
            </label>
          }
        </div>

        <div class="preview">
          <table>
            <thead>
              <tr>
                @for (column of p.columns; track $index) {
                  <th>
                    {{ column.name }}<span class="type">{{ column.data_type }}</span>
                  </th>
                }
              </tr>
            </thead>
            <tbody>
              @for (row of p.rows; track $index) {
                <tr>
                  @for (cell of row; track $index) {
                    <td [class.null]="cell === null">{{ text(cell) }}</td>
                  }
                </tr>
              }
            </tbody>
          </table>
        </div>
        <p class="muted" i18n="@@import.where">
          The file is copied into a new DuckDB database in dblit's data folder; the file itself is
          not changed. The first {{ p.rows.length }} rows are shown.
        </p>
        @if (error(); as message) {
          <p class="error" role="alert">{{ message }}</p>
        }
        <div class="actions">
          <button type="submit" class="primary" [disabled]="working()" i18n="@@import.run">
            Import
          </button>
          <button
            type="button"
            (click)="cancelled.emit()"
            [disabled]="working()"
            i18n="@@import.cancel"
          >
            Cancel
          </button>
        </div>
      </form>
    }
  `,
  styles: `
    form {
      display: grid;
      gap: 0.75rem;
      max-width: 60rem;
    }
    h2 {
      margin: 0;
      font-size: 1.1rem;
    }
    .options {
      display: flex;
      flex-wrap: wrap;
      gap: 0.75rem;
      align-items: end;
    }
    label {
      display: grid;
      gap: 0.125rem;
      font-size: 0.8125rem;
    }
    .check {
      display: flex;
      gap: 0.375rem;
      align-items: center;
    }
    input,
    select {
      font: inherit;
    }
    .preview {
      overflow: auto;
      max-height: 22rem;
      border: 1px solid var(--border);
      border-radius: 0.375rem;
    }
    table {
      border-collapse: collapse;
      font-size: 0.8125rem;
    }
    th,
    td {
      padding: 0.25rem 0.5rem;
      border-bottom: 1px solid var(--border);
      text-align: left;
      white-space: nowrap;
    }
    .type {
      display: block;
      font-weight: normal;
      color: var(--text-muted);
      font-size: 0.75rem;
    }
    .null {
      color: var(--text-muted);
    }
    .muted {
      margin: 0;
      color: var(--text-muted);
      font-size: 0.8125rem;
    }
    .actions {
      display: flex;
      gap: 0.5rem;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ImportForm {
  private readonly commands = inject(COMMANDS);
  private readonly session = inject(SessionStore);

  readonly preview = input.required<ImportPreview>();
  readonly cancelled = output();

  /** A preview read again after an option changed replaces the first one. */
  private readonly updated = signal<ImportPreview | null>(null);
  protected readonly shown = computed(() => this.updated() ?? this.preview());
  protected readonly tableDraft = signal<string | null>(null);
  protected readonly table = computed(() => this.tableDraft() ?? this.shown().table);
  protected readonly working = signal(false);
  protected readonly error = signal<string | null>(null);

  protected text(cell: Cell): string {
    return cell === null ? 'NULL' : String(cell);
  }

  protected delimiterValue(p: ImportPreview): string {
    return p.delimiter === '\t' ? 'tab' : (p.delimiter ?? ',');
  }

  protected setDelimiter(value: string): void {
    void this.reread({ delimiter: value === 'tab' ? '\t' : value });
  }

  protected setHeader(header: boolean): void {
    void this.reread({ header });
  }

  protected setSheet(sheet: string): void {
    void this.reread({ sheet });
  }

  private options(change: Partial<ImportOptions> = {}): ImportOptions {
    const p = this.shown();
    return {
      delimiter: p.kind === 'csv' ? p.delimiter : null,
      header: p.kind === 'parquet' ? null : p.header,
      sheet: p.sheet,
      table: this.table(),
      ...change,
    };
  }

  private async reread(change: Partial<ImportOptions>): Promise<void> {
    this.error.set(null);
    try {
      this.updated.set(await this.commands.previewImport(this.options(change)));
    } catch (error) {
      this.error.set(errorMessage(error));
    }
  }

  protected async run(): Promise<void> {
    this.working.set(true);
    this.error.set(null);
    const ok = await this.session.importFile(this.options());
    this.working.set(false);
    if (!ok) {
      this.error.set(this.session.error());
    }
  }
}

import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  afterNextRender,
  computed,
  input,
  output,
  signal,
  viewChild,
} from '@angular/core';

import { Table } from '../../core/ipc/types';

const MAX_RESULTS = 30;

/** Ctrl+K table finder: type part of a name, arrows to choose, Enter to jump. */
@Component({
  selector: 'app-table-search',
  template: `
    <div
      class="dialog"
      role="dialog"
      aria-modal="true"
      i18n-aria-label="@@search.label"
      aria-label="Find a table"
    >
      <input
        #field
        class="field"
        type="search"
        role="combobox"
        aria-expanded="true"
        aria-autocomplete="list"
        aria-controls="table-search-results"
        [attr.aria-activedescendant]="matches().length ? 'table-search-' + active() : null"
        i18n-placeholder="@@search.placeholder"
        placeholder="Table name"
        [value]="text()"
        (input)="onInput($event)"
        (keydown)="onKey($event)"
      />
      <ul id="table-search-results" class="results" role="listbox">
        @for (table of matches(); track table.id; let i = $index) {
          <li
            [id]="'table-search-' + i"
            role="option"
            [attr.aria-selected]="i === active()"
            [class.active]="i === active()"
            (pointerdown)="$event.preventDefault()"
            tabindex="-1"
            (click)="picked.emit(table.id)"
            (keydown.enter)="picked.emit(table.id)"
          >
            {{ table.name }}
            @if (table.namespace) {
              <span class="ns">{{ table.namespace }}</span>
            }
          </li>
        } @empty {
          <li class="none" i18n="@@search.none">No table matches</li>
        }
      </ul>
    </div>
  `,
  styles: `
    .dialog {
      position: absolute;
      top: 2.75rem;
      left: 50%;
      z-index: 2;
      width: min(26rem, 90%);
      transform: translateX(-50%);
      border: 1px solid var(--border);
      border-radius: 0.5rem;
      background: var(--surface);
      box-shadow: 0 8px 24px rgb(0 0 0 / 0.25);
    }
    .field {
      box-sizing: border-box;
      width: 100%;
      padding: 0.5rem 0.75rem;
      border: 0;
      border-bottom: 1px solid var(--border);
      background: none;
      color: var(--text);
      font: inherit;
      outline: none;
    }
    .results {
      max-height: 18rem;
      margin: 0;
      padding: 0.25rem 0;
      overflow: auto;
      list-style: none;
    }
    li {
      padding: 0.25rem 0.75rem;
      cursor: pointer;
    }
    li.active {
      background: var(--accent-soft);
    }
    .ns,
    .none {
      color: var(--text-muted);
    }
    .ns {
      margin-left: 0.5rem;
      font-size: 0.8125rem;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class TableSearch {
  readonly tables = input.required<readonly Table[]>();
  readonly picked = output<string>();
  readonly closed = output<void>();

  private readonly field = viewChild.required<ElementRef<HTMLInputElement>>('field');
  protected readonly text = signal('');
  protected readonly active = signal(0);

  protected readonly matches = computed(() => {
    const needle = this.text().trim().toLowerCase();
    const all = this.tables();
    if (!needle) {
      return all.slice(0, MAX_RESULTS);
    }
    // Names that start with the text first, then those that contain it.
    const starts = all.filter((t) => t.name.toLowerCase().startsWith(needle));
    const contains = all.filter(
      (t) => !t.name.toLowerCase().startsWith(needle) && t.name.toLowerCase().includes(needle),
    );
    return [...starts, ...contains].slice(0, MAX_RESULTS);
  });

  constructor() {
    afterNextRender(() => this.field().nativeElement.focus());
  }

  protected onInput(event: Event): void {
    this.text.set((event.target as HTMLInputElement).value);
    this.active.set(0);
  }

  protected onKey(event: KeyboardEvent): void {
    const count = this.matches().length;
    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault();
        this.active.update((i) => (count ? (i + 1) % count : 0));
        break;
      case 'ArrowUp':
        event.preventDefault();
        this.active.update((i) => (count ? (i - 1 + count) % count : 0));
        break;
      case 'Enter': {
        event.preventDefault();
        const table = this.matches()[this.active()];
        if (table) {
          this.picked.emit(table.id);
        }
        break;
      }
      case 'Escape':
        event.preventDefault();
        this.closed.emit();
        break;
    }
  }
}

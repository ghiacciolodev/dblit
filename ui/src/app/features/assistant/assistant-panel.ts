import { DecimalPipe } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  OnInit,
  computed,
  effect,
  inject,
  signal,
} from '@angular/core';

import { AssistantStore } from '../../core/assistant.store';
import { SessionStore } from '../../core/session.store';
import { Icon } from '../../shared/icon';
import { ModelSettings } from './model-settings';
import { NotesEditor } from './notes-editor';

@Component({
  selector: 'app-assistant-panel',
  imports: [DecimalPipe, Icon, ModelSettings, NotesEditor],
  templateUrl: './assistant-panel.html',
  styleUrl: './assistant-panel.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AssistantPanel implements OnInit {
  protected readonly assistant = inject(AssistantStore);
  protected readonly session = inject(SessionStore);

  protected readonly draft = signal('');
  /** The download is several gigabytes, so it needs a second click. */
  protected readonly confirmingPull = signal(false);
  protected readonly copied = signal(false);

  /**
   * A question this database can answer, shown in the empty box and written in with Tab. Built
   * from the most referenced table and one that points to it, so it names real tables.
   */
  protected readonly suggestion = computed(() => {
    const schema = this.session.schema();
    if (!schema || schema.tables.length === 0) {
      return '';
    }
    const name = (id: string) => schema.tables.find((t) => t.id === id)?.name ?? id;
    const incoming = new Map<string, number>();
    for (const r of schema.relations) {
      if (r.from_table !== r.to_table) {
        incoming.set(r.to_table, (incoming.get(r.to_table) ?? 0) + 1);
      }
    }
    const target = [...incoming.entries()].sort((a, b) => b[1] - a[1])[0]?.[0];
    const source = schema.relations.find(
      (r) => r.to_table === target && r.from_table !== target,
    )?.from_table;
    if (target && source) {
      return $localize`:@@assistant.suggestionJoin:Which ${name(target)}:parent: have the most ${name(source)}:child:?`;
    }
    return $localize`:@@assistant.suggestionCount:How many rows are in ${schema.tables[0].name}:table:?`;
  });

  constructor() {
    effect(() => {
      // Notes belong to one database: reload them whenever another one opens.
      if (this.session.database()) {
        void this.assistant.loadNotes();
        void this.assistant.loadDescriptions();
      }
      this.assistant.forgetAnswers();
    });
  }

  ngOnInit(): void {
    void this.assistant.check();
  }

  protected submit(): void {
    const text = this.draft().trim();
    if (!text) {
      return;
    }
    void this.assistant.ask(text);
    this.draft.set('');
  }

  protected onKeydown(event: KeyboardEvent): void {
    // Tab in the empty box takes the suggestion; anywhere else it moves on, as usual.
    if (event.key === 'Tab' && !event.shiftKey && !this.draft() && this.suggestion()) {
      event.preventDefault();
      this.draft.set(this.suggestion());
      return;
    }
    // Enter sends, as in a chat; Shift+Enter keeps a new line for longer questions.
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      this.submit();
    }
  }

  protected async copySql(sql: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(sql);
      this.copied.set(true);
      setTimeout(() => this.copied.set(false), 2000);
    } catch {
      // Without clipboard access the query is still in the editor, where it can be copied.
      this.copied.set(false);
    }
  }

  /** The assistant's query back in the editor, run again: the data may have changed. */
  protected runAgain(sql: string): void {
    this.session.replaceQuery(sql);
    void this.session.run();
  }

  protected startPull(): void {
    this.confirmingPull.set(false);
    void this.assistant.pull();
  }

  /**
   * The model's name without the download path and quantisation, which fill the header without
   * telling people anything; the full name stays in the tooltip.
   */
  protected shortModel(model: string): string {
    return model
      .replace(/^hf\.co\/[^/]+\//, '')
      .replace(/:[^:]*$/, '')
      .replace(/-GGUF$/i, '');
  }

  protected tableName(id: string): string {
    return this.session.schema()?.tables.find((t) => t.id === id)?.name ?? id;
  }

  protected tableNames(ids: string[]): string {
    return ids.map((id) => this.tableName(id)).join(', ');
  }

  protected percent(completed: number | null, total: number | null): number | null {
    return completed !== null && total ? Math.min(100, (completed / total) * 100) : null;
  }

  protected gigabytes(bytes: number): number {
    return bytes / 1e9;
  }
}

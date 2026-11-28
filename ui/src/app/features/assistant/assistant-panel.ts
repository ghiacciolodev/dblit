import { DecimalPipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, OnInit, effect, inject, signal } from '@angular/core';

import { AssistantStore } from '../../core/assistant.store';
import { SessionStore } from '../../core/session.store';
import { ModelSettings } from './model-settings';
import { NotesEditor } from './notes-editor';

@Component({
  selector: 'app-assistant-panel',
  imports: [DecimalPipe, ModelSettings, NotesEditor],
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

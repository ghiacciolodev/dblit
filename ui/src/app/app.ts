import {
  ChangeDetectionStrategy,
  Component,
  DOCUMENT,
  LOCALE_ID,
  OnInit,
  effect,
  inject,
  signal,
} from '@angular/core';

import { AppStore } from './core/app.store';
import { COMMANDS } from './core/ipc/commands';
import { Language, errorMessage } from './core/ipc/types';
import { SessionStore } from './core/session.store';
import { AssistantPanel } from './features/assistant/assistant-panel';
import { StartScreen } from './features/connections/start-screen';
import { HistoryList } from './features/results/history-list';
import { ResultsTable } from './features/results/results-table';
import { SchemaDiagram } from './features/schema-diagram/schema-diagram';
import { SqlEditor } from './features/sql-editor/sql-editor';

@Component({
  selector: 'app-root',
  imports: [SchemaDiagram, SqlEditor, ResultsTable, HistoryList, StartScreen, AssistantPanel],
  templateUrl: './app.html',
  styleUrl: './app.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class App implements OnInit {
  protected readonly store = inject(AppStore);
  protected readonly session = inject(SessionStore);
  private readonly document = inject(DOCUMENT);
  private readonly commands = inject(COMMANDS);
  /** The language this interface was built in: `en` or `it`. */
  protected readonly locale = inject(LOCALE_ID).slice(0, 2);

  protected readonly tab = signal<'results' | 'history'>('results');

  constructor() {
    effect(() => {
      // "system" leaves the attribute off so the prefers-color-scheme rules in styles.css apply.
      const theme = this.store.theme();
      const root = this.document.documentElement;
      if (theme === 'system') {
        root.removeAttribute('data-theme');
      } else {
        root.setAttribute('data-theme', theme);
      }
    });

    effect(() => {
      // A finished run brings the results back into view.
      if (this.session.running()) {
        this.tab.set('results');
      }
    });
  }

  /**
   * Saves the language and loads the interface built for it. The open database stays open in
   * the backend, and the page finds it again when it starts.
   */
  protected async setLanguage(language: Language): Promise<void> {
    try {
      const shown = await this.commands.setLanguage(language);
      if (shown !== this.locale) {
        this.document.location.assign(new URL(`../${shown}/`, this.document.baseURI).href);
      } else {
        await this.store.load();
      }
    } catch (error) {
      this.session.error.set(errorMessage(error));
    }
  }

  ngOnInit(): void {
    void this.store.load();
    void this.store.checkUpdate();
    void this.session.restore();
  }
}

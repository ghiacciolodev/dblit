import {
  ChangeDetectionStrategy,
  Component,
  DOCUMENT,
  OnInit,
  effect,
  inject,
  signal,
} from '@angular/core';

import { AppStore } from './core/app.store';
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

  ngOnInit(): void {
    void this.store.load();
    void this.session.restore();
  }
}

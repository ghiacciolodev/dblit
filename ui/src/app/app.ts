import {
  ChangeDetectionStrategy,
  Component,
  DOCUMENT,
  OnInit,
  effect,
  inject,
} from '@angular/core';

import { AppStore } from './core/app.store';
import { SessionStore } from './core/session.store';
import { QueryBox } from './features/query-box/query-box';
import { SchemaDiagram } from './features/schema-diagram/schema-diagram';

@Component({
  selector: 'app-root',
  imports: [SchemaDiagram, QueryBox],
  templateUrl: './app.html',
  styleUrl: './app.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class App implements OnInit {
  protected readonly store = inject(AppStore);
  protected readonly session = inject(SessionStore);
  private readonly document = inject(DOCUMENT);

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
  }

  ngOnInit(): void {
    void this.store.load();
  }
}

import {
  ChangeDetectionStrategy,
  Component,
  DOCUMENT,
  ElementRef,
  LOCALE_ID,
  OnInit,
  computed,
  effect,
  inject,
  signal,
  untracked,
  viewChild,
} from '@angular/core';

import { AppStore } from './core/app.store';
import { AssistantStore } from './core/assistant.store';
import { DEFAULT_LAYOUT, LayoutStore } from './core/layout.store';
import { COMMANDS } from './core/ipc/commands';
import { Language, Theme, errorMessage } from './core/ipc/types';
import { SessionStore } from './core/session.store';
import { UiCommand, UiCommands } from './core/ui-commands';
import { AssistantPanel } from './features/assistant/assistant-panel';
import { StartScreen } from './features/connections/start-screen';
import { HistoryList } from './features/results/history-list';
import { ResultsTable } from './features/results/results-table';
import { SchemaDiagram } from './features/schema-diagram/schema-diagram';
import { SqlEditor } from './features/sql-editor/sql-editor';
import { Icon } from './shared/icon';
import { Logo } from './shared/logo';
import { MenuBar, MenuEntry, MenuModel } from './shared/menu';
import { Splitter } from './shared/splitter';

@Component({
  selector: 'app-root',
  imports: [
    SchemaDiagram,
    SqlEditor,
    ResultsTable,
    HistoryList,
    StartScreen,
    AssistantPanel,
    MenuBar,
    Icon,
    Logo,
    Splitter,
  ],
  templateUrl: './app.html',
  styleUrl: './app.css',
  host: { '(document:keydown)': 'onKeydown($event)' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class App implements OnInit {
  protected readonly store = inject(AppStore);
  protected readonly session = inject(SessionStore);
  protected readonly assistant = inject(AssistantStore);
  private readonly ui = inject(UiCommands);
  private readonly document = inject(DOCUMENT);
  private readonly commands = inject(COMMANDS);
  /** The language this interface was built in: `en` or `it`. */
  protected readonly locale = inject(LOCALE_ID).slice(0, 2);

  protected readonly tab = signal<'results' | 'history'>('results');
  /**
   * Notices closed with their x: the configuration's, and each connection warning by kind.
   * Connection warnings come back with the next database, so closing one never hides it for a
   * server it was not read for.
   */
  protected readonly dismissed = signal<ReadonlySet<string>>(new Set());
  /** The assistant panel can step aside for more room (View menu). */
  protected readonly showAssistant = signal(true);

  protected readonly panels = inject(LayoutStore);
  protected readonly defaults = DEFAULT_LAYOUT;
  private readonly workspace = viewChild<ElementRef<HTMLElement>>('workspace');

  /** The grid tracks: panels in fractions or pixels, 8px for each divider between them. */
  protected readonly columns = computed(() => {
    const { editor, assistant } = this.panels.layout();
    const lower = `minmax(0, ${editor}fr) 8px minmax(0, ${1 - editor}fr)`;
    return this.showAssistant() ? `${lower} 8px ${assistant}px` : lower;
  });
  protected readonly rows = computed(() => {
    const { diagram } = this.panels.layout();
    return `minmax(0, ${diagram}fr) 8px minmax(0, ${1 - diagram}fr)`;
  });

  private readonly menuBar = viewChild(MenuBar);
  private readonly shortcutsDialog = viewChild<ElementRef<HTMLDialogElement>>('shortcuts');
  private readonly aboutDialog = viewChild<ElementRef<HTMLDialogElement>>('about');

  /**
   * The menu bar. Every action of the app is here, with its shortcut, so nothing has to be
   * remembered; what cannot be done right now is shown disabled rather than hidden.
   */
  protected readonly menus = computed<MenuModel[]>(() => {
    const open = this.session.database() !== null;
    const available = this.ui.available();
    const has = (id: UiCommand) => available.has(id);
    const result = this.session.result() !== null;
    const running = this.session.running();
    const query = this.session.query().trim() !== '';
    const run = (id: UiCommand) => () => this.ui.run(id);
    const item = (
      label: string,
      action: () => unknown,
      options: Partial<Omit<Extract<MenuEntry, { kind: 'action' }>, 'kind' | 'label' | 'run'>> = {},
    ): MenuEntry => ({ kind: 'action', label, run: action, ...options });
    const separator: MenuEntry = { kind: 'separator' };
    const heading = (label: string): MenuEntry => ({ kind: 'heading', label });

    const theme = this.store.theme();
    const language = this.store.language();
    const themes: [Theme, string][] = [
      ['system', $localize`:@@menu.themeSystem:Same as the system`],
      ['light', $localize`:@@menu.themeLight:Light`],
      ['dark', $localize`:@@menu.themeDark:Dark`],
    ];
    const languages: [Language, string][] = [
      ['system', $localize`:@@app.languageSystem:System language`],
      // Each language is named in itself, so it can be found whatever the current one.
      ['en', 'English'],
      ['it', 'Italiano'],
    ];

    return [
      {
        label: $localize`:@@menu.file:File`,
        entries: [
          item($localize`:@@menu.open:Open file...`, () => this.session.open(), {
            shortcut: 'Ctrl+O',
          }),
          item($localize`:@@menu.import:Import file...`, () => this.fromStart('import')),
          item($localize`:@@menu.newConnection:New connection...`, () =>
            this.fromStart('newConnection'),
          ),
          separator,
          heading($localize`:@@menu.exportResults:Export results`),
          item($localize`:@@results.copy:Copy as table`, run('results.copy'), {
            disabled: !result || !has('results.copy'),
          }),
          item($localize`:@@results.export:Save as CSV...`, run('results.csv'), {
            disabled: !result || !has('results.csv'),
          }),
          heading($localize`:@@menu.exportDiagram:Export diagram`),
          item($localize`:@@diagram.exportPng:PNG image...`, run('diagram.png'), {
            disabled: !has('diagram.png'),
          }),
          item($localize`:@@diagram.exportMermaid:Mermaid ER diagram...`, run('diagram.mermaid'), {
            disabled: !has('diagram.mermaid'),
          }),
          item($localize`:@@diagram.exportDrawio:draw.io diagram...`, run('diagram.drawio'), {
            disabled: !has('diagram.drawio'),
          }),
          separator,
          item($localize`:@@menu.close:Close database`, () => this.session.close(), {
            disabled: !open,
          }),
        ],
      },
      {
        label: $localize`:@@menu.query:Query`,
        entries: [
          item($localize`:@@editor.run:Run`, () => this.session.run(), {
            shortcut: 'Ctrl+Enter',
            disabled: !open || running || !query,
          }),
          item($localize`:@@editor.cancel:Stop`, () => this.session.cancel(), {
            shortcut: 'Esc',
            disabled: !running,
          }),
          item($localize`:@@editor.format:Format`, () => this.session.format(), {
            shortcut: 'Shift+Alt+F',
            disabled: !open || !query,
          }),
          separator,
          item($localize`:@@menu.clearQuery:Clear query`, () => this.session.clearQuery(), {
            disabled: !open || running || this.session.query() === '',
          }),
          item($localize`:@@menu.clearResults:Clear results`, () => this.session.clearResults(), {
            disabled: !result && this.session.runError() === null,
          }),
        ],
      },
      {
        label: $localize`:@@menu.view:View`,
        entries: [
          item($localize`:@@menu.assistant:Assistant`, () => this.showAssistant.update((v) => !v), {
            role: 'checkbox',
            checked: this.showAssistant(),
            disabled: !open,
          }),
          item($localize`:@@menu.history:Query history`, () => this.tab.set('history'), {
            disabled: !open,
          }),
          separator,
          item($localize`:@@menu.find:Find table...`, run('diagram.find'), {
            shortcut: 'Ctrl+K',
            disabled: !has('diagram.find'),
          }),
          item($localize`:@@menu.fit:Fit diagram`, run('diagram.fit'), {
            disabled: !has('diagram.fit'),
          }),
          item($localize`:@@diagram.reset:Reset layout`, run('diagram.resetLayout'), {
            disabled: !has('diagram.resetLayout') || this.session.positions().size === 0,
          }),
          item($localize`:@@menu.resetPanels:Reset panel sizes`, () => this.panels.reset(), {
            disabled: !open,
          }),
          separator,
          heading($localize`:@@menu.appearance:Appearance`),
          ...themes.map(([value, label]) =>
            item(label, () => this.setTheme(value), { role: 'radio', checked: theme === value }),
          ),
          heading($localize`:@@app.language:Language`),
          ...languages.map(([value, label]) =>
            item(label, () => this.setLanguage(value), {
              role: 'radio',
              checked: language === value,
            }),
          ),
        ],
      },
      {
        label: $localize`:@@menu.help:Help`,
        entries: [
          item(
            $localize`:@@menu.shortcuts:Keyboard shortcuts`,
            () => this.openDialog('shortcuts'),
            {
              shortcut: 'F1',
            },
          ),
          item($localize`:@@menu.about:About dblit`, () => this.openDialog('about')),
        ],
      },
    ];
  });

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
      this.session.database();
      untracked(() =>
        this.dismissed.update((closed) => new Set([...closed].filter((key) => key === 'config'))),
      );
    });

    effect(() => {
      // A finished run brings the results back into view.
      if (this.session.running()) {
        this.tab.set('results');
      }
    });
  }

  /**
   * Shortcuts that work wherever the focus is. Ctrl+K belongs to the diagram, Ctrl+Enter and
   * Escape to the editor, which handle them themselves.
   */
  protected onKeydown(event: KeyboardEvent): void {
    if (event.defaultPrevented) {
      return;
    }
    const ctrl = event.ctrlKey || event.metaKey;
    if (event.key === 'F10' && !ctrl && !event.shiftKey) {
      event.preventDefault();
      this.menuBar()?.focusFirst();
    } else if (event.key === 'F1') {
      event.preventDefault();
      this.openDialog('shortcuts');
    } else if (ctrl && !event.shiftKey && event.key.toLowerCase() === 'o') {
      event.preventDefault();
      void this.session.open();
    } else if (ctrl && event.key === 'Enter' && this.session.database()) {
      event.preventDefault();
      void this.session.run();
    } else if (event.key === 'Escape' && this.session.running()) {
      void this.session.cancel();
    }
  }

  protected dismiss(key: string): void {
    this.dismissed.update((closed) => new Set(closed).add(key));
  }

  protected percent(share: number): number {
    return Math.round(share * 100);
  }

  /** The workspace's inner size, without its padding and the dividers. */
  private room(): { width: number; height: number } {
    const el = this.workspace()?.nativeElement;
    if (!el) {
      return { width: 0, height: 0 };
    }
    const style = getComputedStyle(el);
    const padX = parseFloat(style.paddingLeft) + parseFloat(style.paddingRight);
    const padY = parseFloat(style.paddingTop) + parseFloat(style.paddingBottom);
    return { width: el.clientWidth - padX, height: el.clientHeight - padY - 8 };
  }

  protected resizeDiagram(dy: number): void {
    const { height } = this.room();
    if (height > 0) {
      this.panels.set({ diagram: this.panels.layout().diagram + dy / height });
    }
  }

  protected resizeEditor(dx: number): void {
    const { width } = this.room();
    const side = this.showAssistant() ? this.panels.layout().assistant + 8 : 0;
    const lower = width - side - 8;
    if (lower > 0) {
      this.panels.set({ editor: this.panels.layout().editor + dx / lower });
    }
  }

  /** Dragging the divider left widens the assistant; it never takes more than half the room. */
  protected resizeAssistant(dx: number): void {
    const { width } = this.room();
    const next = this.panels.layout().assistant - dx;
    this.panels.set({ assistant: width > 0 ? Math.min(next, width / 2) : next });
  }

  protected openDialog(which: 'shortcuts' | 'about'): void {
    const dialog = (which === 'shortcuts' ? this.shortcutsDialog() : this.aboutDialog())
      ?.nativeElement;
    if (dialog && !dialog.open) {
      dialog.showModal();
    }
  }

  /** Import and new connection live on the start screen; with a database open, it closes first. */
  private async fromStart(action: 'import' | 'newConnection'): Promise<void> {
    if (this.session.database()) {
      this.ui.pendingStart.set(action);
      await this.session.close();
    } else {
      this.ui.run(action === 'import' ? 'start.import' : 'start.newConnection');
    }
  }

  private async setTheme(theme: Theme): Promise<void> {
    try {
      await this.store.setTheme(theme);
    } catch (error) {
      this.session.error.set(errorMessage(error));
    }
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

import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  OnDestroy,
  afterNextRender,
  computed,
  effect,
  inject,
  untracked,
  viewChild,
} from '@angular/core';
import { basicSetup } from 'codemirror';
import { setDiagnostics } from '@codemirror/lint';
import { Compartment, EditorState, Prec } from '@codemirror/state';
import { EditorView, keymap, placeholder } from '@codemirror/view';

import { SessionStore } from '../../core/session.store';
import { Icon } from '../../shared/icon';
import {
  editorHighlight,
  editorTheme,
  languageFor,
  lintDiagnostics,
  marksFor,
  setTableMarks,
  tableMarks,
} from './editor-setup';

@Component({
  selector: 'app-sql-editor',
  imports: [Icon],
  templateUrl: './sql-editor.html',
  styleUrl: './sql-editor.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SqlEditor implements OnDestroy {
  protected readonly session = inject(SessionStore);
  private readonly host = viewChild.required<ElementRef<HTMLDivElement>>('host');
  private view: EditorView | null = null;
  private readonly language = new Compartment();

  protected readonly syntax = computed(
    () => this.session.footprint()?.diagnostics.find((d) => d.kind === 'syntax') ?? null,
  );
  protected readonly problems = computed(
    () => this.session.footprint()?.diagnostics.filter((d) => d.kind !== 'syntax').length ?? 0,
  );

  constructor() {
    afterNextRender(() => this.create());

    effect(() => {
      const schema = this.session.schema();
      untracked(() =>
        this.view?.dispatch({
          effects: this.language.reconfigure(languageFor(schema, () => this.session.footprint())),
        }),
      );
    });

    effect(() => {
      const footprint = this.session.footprint();
      untracked(() => {
        const view = this.view;
        if (view) {
          view.dispatch(
            setDiagnostics(view.state, lintDiagnostics(footprint, view.state.doc.length)),
          );
        }
      });
    });

    effect(() => {
      const hovered = this.session.hoveredTable();
      const footprint = this.session.footprint();
      untracked(() => {
        const view = this.view;
        if (view) {
          view.dispatch({
            effects: setTableMarks.of(marksFor(hovered, footprint, view.state.doc.length)),
          });
        }
      });
    });
  }

  ngOnDestroy(): void {
    this.session.unregisterEditor();
    this.view?.destroy();
  }

  private create(): void {
    const run = () => {
      void this.session.run();
      return true;
    };
    const format = () => {
      void this.session.format();
      return true;
    };
    const cancel = () => {
      if (!this.session.running()) {
        return false;
      }
      void this.session.cancel();
      return true;
    };

    this.view = new EditorView({
      parent: this.host().nativeElement,
      state: EditorState.create({
        doc: this.session.query(),
        extensions: [
          // Above basicSetup, so Ctrl+Enter runs instead of inserting a line.
          Prec.highest(
            keymap.of([
              { key: 'Mod-Enter', run },
              { key: 'Shift-Alt-f', run: format },
              { key: 'Escape', run: cancel },
            ]),
          ),
          basicSetup,
          this.language.of(languageFor(this.session.schema(), () => this.session.footprint())),
          tableMarks,
          editorTheme,
          editorHighlight,
          placeholder('SELECT ... FROM ... JOIN ...'),
          EditorView.contentAttributes.of({
            'aria-label': $localize`:@@editor.ariaLabel:SQL query`,
          }),
          EditorView.updateListener.of((update) => {
            if (update.docChanged) {
              this.session.setQuery(update.state.doc.toString());
            }
          }),
        ],
      }),
    });

    this.session.registerEditor(
      (text) => {
        const view = this.view;
        if (view) {
          view.dispatch(view.state.replaceSelection(text));
          view.focus();
        }
      },
      (text) => {
        const view = this.view;
        if (view && view.state.doc.toString() !== text) {
          view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
        }
      },
    );
  }
}

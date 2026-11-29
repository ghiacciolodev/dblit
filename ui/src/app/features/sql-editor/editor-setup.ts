import { Completion, CompletionContext, CompletionSource } from '@codemirror/autocomplete';
import { PostgreSQL, SQLConfig, SQLNamespace, SQLite, sql } from '@codemirror/lang-sql';
import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
import { Diagnostic as LintDiagnostic } from '@codemirror/lint';
import { Extension, Range, StateEffect, StateField } from '@codemirror/state';
import { Decoration, DecorationSet, EditorView } from '@codemirror/view';
import { tags } from '@lezer/highlight';

import { QueryFootprint, Schema } from '../../core/ipc/types';

/**
 * Language support for the open database: dialect, table and column completion, and JOIN
 * suggestions that follow known relations.
 */
export function languageFor(
  schema: Schema | null,
  footprint: () => QueryFootprint | null,
): Extension {
  const config: SQLConfig = {
    // CodeMirror has no DuckDB dialect; PostgreSQL is the closest in syntax.
    dialect: schema?.dialect === 'duckdb' ? PostgreSQL : SQLite,
    upperCaseKeywords: true,
    schema: schema ? completionSchema(schema) : undefined,
    defaultSchema: schema?.dialect === 'duckdb' ? 'main' : undefined,
  };
  const support = sql(config);
  if (!schema) {
    return support;
  }
  return [support, support.language.data.of({ autocomplete: joinCompletions(schema, footprint) })];
}

function completionSchema(schema: Schema): SQLNamespace {
  const columns = (table: Schema['tables'][number]): Completion[] =>
    table.columns.map((c) => ({ label: c.name, type: 'property', detail: c.data_type }));
  if (schema.dialect === 'duckdb') {
    const namespaces: Record<string, Record<string, Completion[]>> = {};
    for (const table of schema.tables) {
      const ns = table.namespace ?? 'main';
      (namespaces[ns] ??= {})[table.name] = columns(table);
    }
    return namespaces;
  }
  const tables: Record<string, Completion[]> = {};
  for (const table of schema.tables) {
    tables[table.name] = columns(table);
  }
  return tables;
}

/**
 * After `JOIN `, proposes the tables related to those already in the query, with the ON
 * condition filled in from the relation.
 */
function joinCompletions(schema: Schema, footprint: () => QueryFootprint | null): CompletionSource {
  return (context: CompletionContext) => {
    if (!context.matchBefore(/\bjoin\s+\w*$/i)) {
      return null;
    }
    const word = context.matchBefore(/\w*$/);
    const used = (footprint()?.tables ?? []).filter((t) => t.table_id !== null);
    if (!word || used.length === 0) {
      return null;
    }
    const byId = new Map(schema.tables.map((t) => [t.id, t]));
    const takenAliases = new Set(used.map((u) => (u.alias ?? u.name).toLowerCase()));
    const options: Completion[] = [];
    for (const use of used) {
      const here = use.alias ?? use.name;
      for (const relation of schema.relations) {
        const outgoing = relation.from_table === use.table_id;
        const incoming = relation.to_table === use.table_id;
        if (!outgoing && !incoming) {
          continue;
        }
        const other = byId.get(outgoing ? relation.to_table : relation.from_table);
        if (!other) {
          continue;
        }
        const alias = freeAlias(other.name, takenAliases);
        const ours = outgoing ? relation.from_columns : relation.to_columns;
        const theirs = outgoing ? relation.to_columns : relation.from_columns;
        const condition = ours
          .map((column, i) => `${alias}.${theirs[i]} = ${here}.${column}`)
          .join(' AND ');
        options.push({
          label: `${other.name} ${alias} ON ${condition}`,
          type: 'class',
          detail: relation.source === 'declared' ? 'foreign key' : 'inferred',
          boost: relation.source === 'declared' ? 2 : 1,
        });
      }
    }
    return options.length ? { from: word.from, options, validFor: /^\w*$/ } : null;
  };
}

/** Initials of the table name, with a number when already taken in the query. */
function freeAlias(name: string, taken: ReadonlySet<string>): string {
  const initials =
    name
      .split(/[_\s]+/)
      .filter(Boolean)
      .map((part) => part[0])
      .join('')
      .toLowerCase() || 't';
  let alias = initials;
  for (let n = 2; taken.has(alias); n++) {
    alias = `${initials}${n}`;
  }
  return alias;
}

/** Footprint diagnostics as editor underlines. Syntax errors stay in the status line: while
 * typing, a query is invalid most of the time and an underline there would only flicker. */
export function lintDiagnostics(
  footprint: QueryFootprint | null,
  docLength: number,
): LintDiagnostic[] {
  const out: LintDiagnostic[] = [];
  for (const d of footprint?.diagnostics ?? []) {
    if (!d.span || d.kind === 'syntax') {
      continue;
    }
    const from = Math.min(d.span.start, docLength);
    const to = Math.min(Math.max(d.span.end, from), docLength);
    out.push({ from, to, severity: d.severity, message: d.message });
  }
  return out;
}

export const setTableMarks = StateEffect.define<Range<Decoration>[]>();

const tableMark = Decoration.mark({ class: 'cm-table-mark' });

/** Marks the places where the table under the mouse in the diagram appears in the query. */
export const tableMarks = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(marks, tr) {
    let next = marks.map(tr.changes);
    for (const effect of tr.effects) {
      if (effect.is(setTableMarks)) {
        next = Decoration.set(effect.value, true);
      }
    }
    return next;
  },
  provide: (field) => EditorView.decorations.from(field),
});

export function marksFor(
  tableId: string | null,
  footprint: QueryFootprint | null,
  docLength: number,
): Range<Decoration>[] {
  if (!tableId || !footprint) {
    return [];
  }
  const spans = [
    ...footprint.tables.filter((t) => t.table_id === tableId).map((t) => t.span),
    ...footprint.columns.filter((c) => c.table_id === tableId).map((c) => c.span),
  ];
  return spans
    .filter((s) => s.end > s.start && s.end <= docLength)
    .sort((a, b) => a.start - b.start || a.end - b.end)
    .map((s) => tableMark.range(s.start, s.end));
}

export const editorTheme = EditorView.theme({
  '&': {
    height: '100%',
    fontSize: '13px',
    backgroundColor: 'var(--surface)',
    color: 'var(--text)',
  },
  '.cm-scroller': { fontFamily: 'var(--font-mono)', lineHeight: '1.6' },
  '.cm-content': { caretColor: 'var(--accent)', padding: '0.5rem 0' },
  '.cm-gutters': {
    backgroundColor: 'var(--surface)',
    color: 'var(--text-muted)',
    border: 'none',
  },
  '.cm-activeLine': { backgroundColor: 'var(--hover)' },
  '.cm-activeLineGutter': { backgroundColor: 'transparent', color: 'var(--text)' },
  '&.cm-focused': { outline: 'none' },
  '&.cm-focused .cm-selectionBackground, .cm-selectionBackground': {
    backgroundColor: 'var(--selection)',
  },
  '.cm-placeholder': { color: 'var(--text-muted)' },
  '.cm-table-mark': {
    backgroundColor: 'var(--accent-soft)',
    borderRadius: '3px',
  },
  '.cm-tooltip': {
    backgroundColor: 'var(--surface)',
    color: 'var(--text)',
    border: '1px solid var(--border)',
    borderRadius: '8px',
    boxShadow: 'var(--shadow-pop)',
    overflow: 'hidden',
  },
  '.cm-tooltip-autocomplete > ul > li[aria-selected]': {
    backgroundColor: 'var(--accent)',
    color: 'var(--accent-text)',
  },
});

/**
 * Syntax colours from the app's tokens, so they follow the light and dark themes; CodeMirror's
 * default palette is made for light backgrounds only.
 */
export const editorHighlight = syntaxHighlighting(
  HighlightStyle.define([
    { tag: tags.keyword, color: 'var(--syntax-keyword)' },
    { tag: [tags.string, tags.special(tags.string)], color: 'var(--syntax-string)' },
    { tag: [tags.number, tags.bool, tags.null], color: 'var(--syntax-number)' },
    { tag: tags.typeName, color: 'var(--syntax-number)' },
    { tag: [tags.lineComment, tags.blockComment], color: 'var(--text-muted)', fontStyle: 'italic' },
    { tag: [tags.operator, tags.punctuation], color: 'var(--text-muted)' },
  ]),
);

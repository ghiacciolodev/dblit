import { Injectable, InjectionToken, computed, inject, signal } from '@angular/core';
import { Channel } from '@tauri-apps/api/core';

import { COMMANDS, Commands } from './ipc/commands';
import {
  Answer,
  ApiService,
  DescribeProgress,
  Description,
  AssistantStatus,
  Note,
  ProviderChoice,
  PullProgress,
  Step,
  errorCode,
  errorMessage,
} from './ipc/types';
import { SessionStore } from './session.store';

/** What a channel needs to deliver messages; the real one exists only inside Tauri. */
export interface MessageChannel<T> {
  onmessage: (message: T) => void;
}

/** Creates the channels commands stream on, so tests can drive them without Tauri. */
export const CHANNELS = new InjectionToken<<T>() => MessageChannel<T>>('dblit channels', {
  providedIn: 'root',
  factory: () => () => new Channel(),
});

/** One line of the step list. Writing progress updates the line of its attempt in place. */
export type StepView = Step | { kind: 'writing'; attempt: number; chunks: number };

/** The last question answered with a query: a question that names no table continues it. */
interface Answered {
  question: string;
  sql: string;
}

/** A question from the model waiting for the user's reply. */
interface Clarification {
  question: string;
  asked: string;
}

@Injectable({ providedIn: 'root' })
export class AssistantStore {
  private readonly commands = inject(COMMANDS);
  private readonly channel = inject(CHANNELS);
  private readonly session = inject(SessionStore);

  readonly status = signal<AssistantStatus | null>(null);
  readonly checking = signal(false);
  readonly pulling = signal<PullProgress | null>(null);
  readonly busy = signal(false);
  readonly steps = signal<StepView[]>([]);
  readonly answer = signal<Answer | null>(null);
  readonly error = signal<string | null>(null);
  readonly clarification = signal<Clarification | null>(null);
  /** Kept for the next question; cleared when another database opens. */
  readonly answered = signal<Answered | null>(null);
  /** What the user wrote about tables and columns of the open database. */
  readonly notes = signal<Note[]>([]);
  /** What the model wrote about them; shown where the user wrote nothing. */
  readonly descriptions = signal<Description[]>([]);
  readonly describing = signal<DescribeProgress | null>(null);

  readonly ready = computed(() => {
    const status = this.status();
    return status !== null && status.error === null && status.model_installed;
  });

  async check(): Promise<void> {
    this.checking.set(true);
    try {
      this.status.set(await this.commands.assistantStatus());
    } catch (error) {
      this.error.set(errorMessage(error));
    } finally {
      this.checking.set(false);
    }
  }

  /** Switches the model and saves the choice; `apiKey` replaces the saved key when given. */
  async saveModel(choice: ProviderChoice, apiKey: string | null): Promise<boolean> {
    this.error.set(null);
    try {
      this.status.set(await this.commands.saveModelSettings(choice, apiKey));
      return true;
    } catch (error) {
      this.error.set(errorMessage(error));
      return false;
    }
  }

  async forgetKey(service: ApiService): Promise<void> {
    this.error.set(null);
    try {
      this.status.set(await this.commands.forgetApiKey(service));
    } catch (error) {
      this.error.set(errorMessage(error));
    }
  }

  /** Downloads the configured model; the panel asks the user before calling this. */
  async pull(): Promise<void> {
    const channel = this.channel<PullProgress>();
    channel.onmessage = (progress) => this.pulling.set(progress);
    this.pulling.set({ status: 'starting', total: null, completed: null });
    this.error.set(null);
    try {
      // The generated argument type is the Deserialize shape of the same struct.
      await this.commands.pullModel(channel as Parameters<Commands['pullModel']>[0]);
    } catch (error) {
      if (errorCode(error) !== 'cancelled') {
        this.error.set(errorMessage(error));
      }
    } finally {
      this.pulling.set(null);
      await this.check();
    }
  }

  async ask(text: string): Promise<void> {
    const pending = this.clarification();
    // The pipeline answers one message; a reply to the model's question travels with the
    // original question so the model sees both.
    const question = pending ? `${pending.asked}\n${pending.question} ${text}` : text;
    if (!question.trim() || this.busy() || !this.session.database()) {
      return;
    }
    this.busy.set(true);
    this.steps.set([]);
    this.answer.set(null);
    this.error.set(null);
    this.clarification.set(null);

    const channel = this.channel<Step>();
    channel.onmessage = (step) => this.record(step);
    try {
      const selected = this.session.selectedTable();
      const answer = await this.commands.askAssistant(
        question,
        this.answered(),
        selected ? [selected] : [],
        channel as Channel<Step>,
      );
      this.answer.set(answer);
      this.adopt(answer, question);
    } catch (error) {
      if (errorCode(error) === 'model_unavailable') {
        void this.check();
      }
      if (errorCode(error) !== 'cancelled') {
        this.error.set(errorMessage(error));
      }
    } finally {
      this.busy.set(false);
      this.session.suggestedTables.set(new Set());
    }
  }

  async cancel(): Promise<void> {
    await this.commands.cancelAssistant();
  }

  /** Another database: earlier answers say nothing about it. */
  forgetAnswers(): void {
    this.answered.set(null);
    this.clarification.set(null);
  }

  async loadNotes(): Promise<void> {
    if (!this.session.database()) {
      this.notes.set([]);
      return;
    }
    try {
      this.notes.set(await this.commands.listNotes());
    } catch {
      // Notes help the model but are not needed to use it; a failed read leaves none.
      this.notes.set([]);
    }
  }

  async loadDescriptions(): Promise<void> {
    if (!this.session.database()) {
      this.descriptions.set([]);
      return;
    }
    try {
      this.descriptions.set(await this.commands.listDescriptions());
    } catch {
      this.descriptions.set([]);
    }
  }

  /** Has the model describe the tables not described yet, or all of them with `again`. */
  async describe(again: boolean): Promise<void> {
    if (this.busy() || this.describing() || !this.session.database()) {
      return;
    }
    const channel = this.channel<DescribeProgress>();
    channel.onmessage = (progress) => this.describing.set(progress);
    this.describing.set({ done: 0, total: 0, table: null });
    this.error.set(null);
    try {
      this.descriptions.set(
        await this.commands.describeTables(
          again,
          channel as Parameters<Commands['describeTables']>[1],
        ),
      );
    } catch (error) {
      if (errorCode(error) !== 'cancelled') {
        this.error.set(errorMessage(error));
      }
      // Tables finished before a stop are saved; show them.
      await this.loadDescriptions();
    } finally {
      this.describing.set(null);
    }
  }

  description(tableId: string, column: string | null): string {
    return (
      this.descriptions().find((d) => d.table_id === tableId && (d.column ?? null) === column)
        ?.text ?? ''
    );
  }

  note(tableId: string, column: string | null): string {
    return (
      this.notes().find((n) => n.table_id === tableId && (n.column ?? null) === column)?.text ?? ''
    );
  }

  /** Saves a note; empty text removes it. Unchanged text is not sent. */
  async saveNote(tableId: string, column: string | null, text: string): Promise<void> {
    if (text.trim() === this.note(tableId, column).trim()) {
      return;
    }
    try {
      this.notes.set(await this.commands.saveNote({ table_id: tableId, column, text }));
    } catch (error) {
      this.error.set(errorMessage(error));
    }
  }

  private record(step: Step): void {
    if (step.kind === 'tables') {
      this.session.suggestedTables.set(new Set(step.tables));
    }
    if (step.kind === 'running') {
      // The query about to run is what the diagram should show from now on.
      this.session.replaceQuery(step.sql);
    }
    this.steps.update((steps) => {
      const last = steps.at(-1);
      // Writing progress is one line that updates in place, and the reply replaces it.
      const replaces =
        last?.kind === 'writing' &&
        (step.kind === 'writing' || step.kind === 'reply') &&
        last.attempt === step.attempt;
      return replaces ? [...steps.slice(0, -1), step] : [...steps, step];
    });
  }

  private adopt(answer: Answer, asked: string): void {
    switch (answer.kind) {
      case 'query':
        this.answered.set({ question: asked, sql: answer.sql });
        this.session.replaceQuery(answer.sql);
        this.session.showResult(answer.result);
        void this.session.loadHistory();
        break;
      case 'failed':
        // The last attempt goes to the editor, where the user can fix it with the diagnostics.
        if (answer.sql) {
          this.session.replaceQuery(answer.sql);
        }
        break;
      case 'question':
        this.clarification.set({ question: answer.question, asked });
        break;
    }
  }
}

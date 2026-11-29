import { TestBed } from '@angular/core/testing';

import { CHANNELS, MessageChannel } from '../../core/assistant.store';
import { COMMANDS, Commands } from '../../core/ipc/commands';
import { Step } from '../../core/ipc/types';
import { SessionStore } from '../../core/session.store';
import { assistantReady, fakeCommands, opened, result, settle } from '../../testing/fixtures';
import { AssistantPanel } from './assistant-panel';

/** A channel the test can push messages into, as the backend would. */
class TestChannel<T> implements MessageChannel<T> {
  onmessage: (message: T) => void = () => undefined;
}

async function render(overrides: Partial<Commands> = {}) {
  TestBed.configureTestingModule({
    imports: [AssistantPanel],
    providers: [
      { provide: COMMANDS, useValue: fakeCommands(overrides) },
      { provide: CHANNELS, useValue: () => new TestChannel() },
    ],
  });
  const session = TestBed.inject(SessionStore);
  session.database.set(opened);
  session.schema.set(opened.schema);
  const fixture = TestBed.createComponent(AssistantPanel);
  fixture.detectChanges();
  await settle();
  fixture.detectChanges();
  return { fixture, el: fixture.nativeElement as HTMLElement, session };
}

function button(el: HTMLElement, text: string): HTMLButtonElement {
  const found = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === text);
  if (!found) {
    throw new Error(`no button "${text}"`);
  }
  return found;
}

async function ask(el: HTMLElement, fixture: { detectChanges(): void }, text: string) {
  const area = el.querySelector('#assistant-question') as HTMLTextAreaElement;
  area.value = text;
  area.dispatchEvent(new Event('input'));
  fixture.detectChanges();
  button(el, 'Ask').click();
  await settle();
  fixture.detectChanges();
}

describe('AssistantPanel', () => {
  it('suggests a question about real tables and writes it in with Tab', async () => {
    const { el, fixture } = await render();
    const area = el.querySelector('#assistant-question') as HTMLTextAreaElement;
    expect(area.placeholder).toBe('Which customers have the most orders?');

    const tab = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
    area.dispatchEvent(tab);
    fixture.detectChanges();
    expect(tab.defaultPrevented).toBe(true);
    expect(area.value).toBe('Which customers have the most orders?');

    // With text in the box, Tab moves on as everywhere else.
    const again = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
    area.dispatchEvent(again);
    expect(again.defaultPrevented).toBe(false);
  });

  it('explains how to start Ollama when it is not running', async () => {
    const { el } = await render({
      assistantStatus: async () => ({
        ...assistantReady,
        version: null,
        error: 'connection refused',
        models: [],
        model_installed: false,
      }),
    });
    expect(el.textContent).toContain('Ollama is not running');
    expect(button(el, 'Check again')).toBeTruthy();
    expect(el.querySelector('#assistant-question')).toBeNull();
  });

  it('asks before downloading a missing model', async () => {
    let pulled = false;
    const { el, fixture } = await render({
      assistantStatus: async () => ({ ...assistantReady, models: [], model_installed: pulled }),
      pullModel: async () => {
        pulled = true;
        return null;
      },
    });

    button(el, 'Download qwen3:4b').click();
    fixture.detectChanges();
    expect(pulled).toBe(false);
    expect(el.textContent).toContain('a few gigabytes');

    button(el, 'Download').click();
    await settle();
    fixture.detectChanges();
    expect(pulled).toBe(true);
    expect(el.querySelector('#assistant-question')).not.toBeNull();
  });

  it('streams the steps and puts the query in the editor', async () => {
    const steps: Step[] = [
      { kind: 'tables', tables: ['customers'], left_out: [] },
      { kind: 'asking', attempt: 0, sent: 'schema and question' },
      { kind: 'writing', attempt: 0, chunks: 1 },
      { kind: 'writing', attempt: 0, chunks: 2 },
      {
        kind: 'reply',
        attempt: 0,
        plan: 'Leggo i clienti.',
        sql: 'SELECT id, name FROM customers',
        elapsed_ms: 1200,
        prompt_tokens: 300,
        output_tokens: 20,
      },
      { kind: 'running', sql: 'SELECT id, name FROM customers' },
    ];
    const seen: string[] = [];
    const { el, fixture, session } = await render({
      askAssistant: async (question, previous, viewed, channel) => {
        seen.push(question);
        for (const step of steps) {
          (channel as unknown as TestChannel<Step>).onmessage(step);
        }
        return fakeCommands().askAssistant(question, previous, viewed, channel);
      },
    });

    await ask(el, fixture, 'Elenca i clienti');

    expect(seen).toEqual(['Elenca i clienti']);
    expect(el.textContent).toContain('Tables: customers');
    // Writing progress updates one line, which the reply then replaces.
    expect(el.querySelectorAll('.steps > li.writing').length).toBe(0);
    expect(el.textContent).toContain('Leggo i clienti.');
    expect(session.query()).toBe('SELECT id, name FROM customers');
    expect(session.result()).toEqual(result);
    expect(el.textContent).toContain('The query is in the editor');
  });

  it('sends the reply to a clarifying question together with the question', async () => {
    const seen: string[] = [];
    const { el, fixture } = await render({
      askAssistant: async (question) => {
        seen.push(question);
        return seen.length === 1
          ? { kind: 'question', question: 'Data di ordine o di spedizione?', plan: '' }
          : fakeCommands().askAssistant(question, null, [], null as never);
      },
    });

    await ask(el, fixture, 'Ordini di marzo');
    expect(el.textContent).toContain('Data di ordine o di spedizione?');

    await ask(el, fixture, 'di ordine');
    expect(seen[1]).toBe('Ordini di marzo\nData di ordine o di spedizione? di ordine');
  });

  it('leaves the last failed attempt in the editor', async () => {
    const { el, fixture, session } = await render({
      askAssistant: async () => ({
        kind: 'failed',
        sql: 'SELECT total FROM orders',
        plan: '',
        problems: ['unknown column total'],
        attempts: 3,
      }),
    });

    await ask(el, fixture, 'totale ordini');

    expect(el.textContent).toContain('unknown column total');
    expect(session.query()).toBe('SELECT total FROM orders');
  });

  it('switches to a model API and saves the key without keeping it', async () => {
    const saved: { provider: string; url: string; key: string | null }[] = [];
    const { el, fixture } = await render({
      saveModelSettings: async (choice, apiKey) => {
        saved.push({ provider: choice.provider, url: choice.api_url, key: apiKey });
        return {
          ...assistantReady,
          provider: choice.provider,
          url: choice.api_url,
          model: choice.api_model,
          local: false,
          version: null,
          models: [],
          key_set: apiKey !== null,
        };
      },
    });

    const api = el.querySelector('input[value=api]') as HTMLInputElement;
    api.click();
    fixture.detectChanges();
    const key = el.querySelector('input[type=password]') as HTMLInputElement;
    key.value = 'gsk_test';
    key.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    button(el, 'Save').click();
    await settle();
    fixture.detectChanges();

    expect(saved).toEqual([
      { provider: 'api', url: 'https://api.groq.com/openai/v1', key: 'gsk_test' },
    ]);
    expect((el.querySelector('input[type=password]') as HTMLInputElement).value).toBe('');
    expect(el.textContent).toContain('never values read from the database');
    expect(el.querySelector('#assistant-question')).not.toBeNull();
  });

  it('fills address and model from the service picked', async () => {
    const saved: { service: string; url: string; model: string }[] = [];
    const { el, fixture } = await render({
      saveModelSettings: async (choice) => {
        saved.push({ service: choice.api_service, url: choice.api_url, model: choice.api_model });
        return { ...assistantReady, provider: choice.provider, api_service: choice.api_service };
      },
    });

    (el.querySelector('input[value=api]') as HTMLInputElement).click();
    fixture.detectChanges();
    const select = el.querySelector('select') as HTMLSelectElement;
    select.value = 'anthropic';
    select.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    button(el, 'Save').click();
    await settle();

    expect(saved).toEqual([
      { service: 'anthropic', url: 'https://api.anthropic.com', model: 'claude-opus-5-5' },
    ]);
  });

  it('copies the query and runs it again', async () => {
    const ran: string[] = [];
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    const { el, fixture } = await render({
      runQuery: async (sql) => {
        ran.push(sql);
        return result;
      },
    });
    await ask(el, fixture, 'Elenca i clienti');

    button(el, 'Copy SQL').click();
    await settle();
    fixture.detectChanges();
    expect(writeText).toHaveBeenCalledWith('SELECT id, name FROM customers');
    expect(el.textContent).toContain('Copied.');

    button(el, 'Run again').click();
    await settle();
    expect(ran).toEqual(['SELECT id, name FROM customers']);
  });

  it('asks for a key when the model API has none', async () => {
    const { el } = await render({
      assistantStatus: async () => ({
        ...assistantReady,
        provider: 'api',
        url: 'https://api.groq.com/openai/v1',
        local: false,
        error: 'no API key is set for the model API',
        key_set: false,
      }),
    });
    expect(el.textContent).toContain('no key is saved');
    expect(el.querySelector('#assistant-question')).toBeNull();
  });

  it('sends the previous answer and the selected table with the next question', async () => {
    const sent: { previous: unknown; viewed: string[] }[] = [];
    const { el, fixture, session } = await render({
      askAssistant: async (question, previous, viewed) => {
        sent.push({ previous, viewed });
        return fakeCommands().askAssistant(question, previous, viewed, null as never);
      },
    });

    await ask(el, fixture, 'Quanti clienti ci sono?');
    session.selectedTable.set('customers');
    await ask(el, fixture, 'E in Italia?');

    expect(sent[0]).toEqual({ previous: null, viewed: [] });
    expect(sent[1]).toEqual({
      previous: { question: 'Quanti clienti ci sono?', sql: 'SELECT id, name FROM customers' },
      viewed: ['customers'],
    });
  });

  it('shows model errors', async () => {
    const { el, fixture } = await render({
      askAssistant: async () => {
        throw { code: 'model_failed', message: 'out of memory' };
      },
    });
    await ask(el, fixture, 'clienti');
    expect(el.querySelector('[role=alert]')?.textContent).toContain('out of memory');
  });
});

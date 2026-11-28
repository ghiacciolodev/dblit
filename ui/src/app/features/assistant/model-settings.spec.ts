import { TestBed } from '@angular/core/testing';

import { AssistantStore } from '../../core/assistant.store';
import { COMMANDS, Commands } from '../../core/ipc/commands';
import { assistantReady, fakeCommands, settle } from '../../testing/fixtures';
import { ModelSettings } from './model-settings';

async function render(overrides: Partial<Commands> = {}) {
  TestBed.configureTestingModule({
    imports: [ModelSettings],
    providers: [{ provide: COMMANDS, useValue: fakeCommands(overrides) }],
  });
  TestBed.inject(AssistantStore).status.set(assistantReady);
  const fixture = TestBed.createComponent(ModelSettings);
  fixture.detectChanges();
  await settle();
  fixture.detectChanges();
  const el = fixture.nativeElement as HTMLElement;
  (el.querySelector('input[value=api]') as HTMLInputElement).click();
  fixture.detectChanges();
  return { fixture, el };
}

function button(el: HTMLElement, text: string): HTMLButtonElement {
  const found = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === text);
  if (!found) {
    throw new Error(`no button "${text}"`);
  }
  return found;
}

describe('ModelSettings', () => {
  it('checks the saved key and offers the listed models', async () => {
    const checked: (string | null)[] = [];
    const { el, fixture } = await render({
      checkApi: async (_choice, apiKey) => {
        checked.push(apiKey);
        return ['llama-3.3-70b', 'openai/gpt-oss-120b'];
      },
    });

    button(el, 'Check').click();
    await settle();
    fixture.detectChanges();

    expect(checked).toEqual([null]);
    expect(el.textContent).toContain('The key works: 2 models available.');
    const options = [...el.querySelectorAll('#api-models option')].map(
      (o) => (o as HTMLOptionElement).value,
    );
    expect(options).toEqual(['llama-3.3-70b', 'openai/gpt-oss-120b']);
  });

  it('warns when the model is not among the listed ones', async () => {
    const { el, fixture } = await render({ checkApi: async () => ['llama-3.3-70b'] });

    button(el, 'Check').click();
    await settle();
    fixture.detectChanges();

    expect(el.textContent).toContain('openai/gpt-oss-120b is not among the 1 models');
  });

  it('shows a refused key', async () => {
    const { el, fixture } = await render({
      checkApi: async () => {
        throw { code: 'model_unavailable', message: 'the API key was refused: Invalid API Key' };
      },
    });

    button(el, 'Check').click();
    await settle();
    fixture.detectChanges();

    expect(el.textContent).toContain('the API key was refused');
  });
});

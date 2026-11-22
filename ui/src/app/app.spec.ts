import { TestBed } from '@angular/core/testing';

import { App } from './app';
import { COMMANDS, Commands } from './core/ipc/commands';
import { AppInfo, ConfigSnapshot } from './core/ipc/types';

const info: AppInfo = {
  version: '1.2.3',
  paths: { config_file: '/cfg/config.toml', data_dir: '/data', log_dir: '/data/logs' },
};

function snapshot(overrides: Partial<ConfigSnapshot> = {}): ConfigSnapshot {
  return {
    config: {
      version: 1,
      general: { language: 'system', theme: 'dark' },
      llm: {
        provider: 'anthropic',
        model: 'claude-opus-5-5',
        effort: 'medium',
        describe_model: 'claude-haiku-5-5',
        ollama_url: 'http://127.0.0.1:11434',
        ollama_model: '',
      },
      limits: {
        max_rows: 1000,
        statement_timeout_ms: 15000,
        max_agent_steps: 8,
        explain_cost_threshold: { postgres: 100000, mysql: 100000 },
      },
      privacy: { sample_rows_to_model: 'ask', max_result_rows_to_model: 50 },
      logging: { level: 'info' },
    },
    warnings: [],
    ...overrides,
  };
}

async function render(fake: Partial<Commands>): Promise<HTMLElement> {
  TestBed.configureTestingModule({
    imports: [App],
    providers: [{ provide: COMMANDS, useValue: fake }],
  });
  const fixture = TestBed.createComponent(App);
  fixture.detectChanges();
  // The fake commands resolve as microtasks; one macrotask later the store has its data.
  await new Promise((resolve) => setTimeout(resolve));
  fixture.detectChanges();
  await fixture.whenStable();
  return fixture.nativeElement as HTMLElement;
}

describe('App', () => {
  afterEach(() => document.documentElement.removeAttribute('data-theme'));

  it('shows the version and the file locations', async () => {
    const el = await render({
      appInfo: async () => info,
      getConfig: async () => snapshot(),
    });

    expect(el.querySelector('.version')?.textContent).toContain('1.2.3');
    expect(el.textContent).toContain('/data/logs');
  });

  it('applies the theme chosen in the configuration', async () => {
    await render({ appInfo: async () => info, getConfig: async () => snapshot() });

    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
  });

  it('lists ignored configuration values', async () => {
    const el = await render({
      appInfo: async () => info,
      getConfig: async () =>
        snapshot({
          warnings: [
            {
              key: 'limits.max_rows',
              value: '0',
              source: '/cfg/config.toml',
              reason: 'invalid value',
            },
          ],
        }),
    });

    expect(el.querySelector('.warnings')?.textContent).toContain('limits.max_rows');
  });

  it('explains the failure when the backend is missing', async () => {
    const el = await render({
      appInfo: async () => {
        throw new Error('no tauri');
      },
      getConfig: async () => snapshot(),
    });

    expect(el.querySelector('[role="alert"]')?.textContent).toContain('no tauri');
  });
});

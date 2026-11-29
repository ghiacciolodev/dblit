import { TestBed } from '@angular/core/testing';

import { App } from './app';
import { COMMANDS, Commands } from './core/ipc/commands';
import { LAYOUT_ENGINE } from './features/schema-diagram/layout-engine';
import { ConnectionWarning } from './core/ipc/types';
import { fakeCommands, fakeLayout, opened, serverInfo, settle, snapshot } from './testing/fixtures';

async function render(commands: Commands) {
  TestBed.configureTestingModule({
    imports: [App],
    providers: [
      { provide: COMMANDS, useValue: commands },
      { provide: LAYOUT_ENGINE, useValue: fakeLayout },
    ],
  });
  const fixture = TestBed.createComponent(App);
  fixture.detectChanges();
  await settle();
  fixture.detectChanges();
  await fixture.whenStable();
  const el = fixture.nativeElement as HTMLElement;
  return { fixture, el };
}

async function step(fixture: { detectChanges(): void }) {
  await settle();
  fixture.detectChanges();
  await settle();
  fixture.detectChanges();
}

function openedWith(warnings: ConnectionWarning[]) {
  return fakeCommands({
    currentDatabase: async () => ({ ...opened, kind: 'postgres', server: serverInfo, warnings }),
  });
}

describe('App', () => {
  afterEach(() => document.documentElement.removeAttribute('data-theme'));

  it('shows the version, files and saved connections', async () => {
    const { el } = await render(fakeCommands());

    expect(el.querySelector('.version')?.textContent).toContain('1.2.3');
    expect(el.textContent).toContain('Open file...');
    expect(el.textContent).toContain('Shop on Postgres');
  });

  it('saves the language chosen and stays when it is the one shown', async () => {
    const chosen: string[] = [];
    let loads = 0;
    const { el, fixture } = await render(
      fakeCommands({
        setLanguage: async (language) => {
          chosen.push(language);
          return 'en';
        },
        getConfig: async () => {
          loads += 1;
          return snapshot();
        },
      }),
    );
    const before = loads;

    const select = el.querySelector('select.language') as HTMLSelectElement;
    expect([...select.options].map((o) => o.value)).toEqual(['system', 'en', 'it']);
    select.value = 'en';
    select.dispatchEvent(new Event('change'));
    await step(fixture);

    expect(chosen).toEqual(['en']);
    expect(loads).toBeGreaterThan(before);
  });

  it('applies the theme chosen in the configuration', async () => {
    await render(fakeCommands());

    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
  });

  it('lists ignored configuration values', async () => {
    const { el } = await render(
      fakeCommands({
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
      }),
    );

    expect(el.querySelector('.warnings')?.textContent).toContain('limits.max_rows');
  });

  it('explains the failure when the backend is missing', async () => {
    const { el } = await render(
      fakeCommands({
        appInfo: async () => {
          throw new Error('no tauri');
        },
      }),
    );

    expect(el.querySelector('[role="alert"]')?.textContent).toContain('no tauri');
  });

  it('lists recent files', async () => {
    const { el } = await render(
      fakeCommands({
        recentSources: async () => [{ source: '/data/shop.sqlite', kind: 'sqlite', opened_at: 1 }],
      }),
    );

    expect(el.querySelector('app-start-screen')?.textContent).toContain('shop.sqlite');
  });

  it('opens a file and shows the diagram, the editor and the results area', async () => {
    const { fixture, el } = await render(fakeCommands());

    (el.querySelector('#files-title ~ button') as HTMLButtonElement).click();
    await step(fixture);

    expect(el.querySelector('.db')?.textContent).toContain('shop.sqlite');
    const titles = [...el.querySelectorAll('.table .title')].map((t) => t.textContent?.trim());
    expect(titles).toEqual(['customers', 'orders', 'products']);
    expect(el.querySelector('app-sql-editor')).not.toBeNull();
    expect(el.querySelector('app-results-table')).not.toBeNull();
  });

  it('keeps connection warnings visible while the database is open', async () => {
    const { el } = await render(
      openedWith([{ kind: 'not_encrypted' }, { kind: 'can_write', reasons: ['INSERT'] }]),
    );

    const text = el.textContent ?? '';
    expect(text).toContain('Not encrypted');
    expect(text).toContain('This user can also write (INSERT)');
  });
});

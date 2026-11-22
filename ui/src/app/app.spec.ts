import { TestBed } from '@angular/core/testing';

import { App } from './app';
import { COMMANDS, Commands } from './core/ipc/commands';
import { LAYOUT_ENGINE } from './features/schema-diagram/layout-engine';
import { fakeCommands, fakeLayout, settle, snapshot } from './testing/fixtures';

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

describe('App', () => {
  afterEach(() => document.documentElement.removeAttribute('data-theme'));

  it('shows the version and invites to open a file', async () => {
    const { el } = await render(fakeCommands());

    expect(el.querySelector('.version')?.textContent).toContain('1.2.3');
    expect(el.querySelector('.empty button')).not.toBeNull();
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

    expect(el.querySelector('.recent')?.textContent).toContain('shop.sqlite');
  });

  it('opens a file and shows the diagram, the editor and the results area', async () => {
    const { fixture, el } = await render(fakeCommands());

    (el.querySelector('.empty button') as HTMLButtonElement).click();
    await step(fixture);

    expect(el.querySelector('.db')?.textContent).toContain('shop.sqlite');
    const titles = [...el.querySelectorAll('.table .title')].map((t) => t.textContent?.trim());
    expect(titles).toEqual(['customers', 'orders', 'products']);
    expect(el.querySelector('app-sql-editor')).not.toBeNull();
    expect(el.querySelector('app-results-table')).not.toBeNull();
  });
});

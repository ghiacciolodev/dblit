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

/** Opens a menu of the menu bar by its label and returns its items. */
function openMenu(el: HTMLElement, fixture: { detectChanges(): void }, label: string) {
  const top = [
    ...el.querySelectorAll<HTMLButtonElement>('[role="menubar"] [role="menuitem"]'),
  ].find((b) => b.textContent?.trim() === label)!;
  top.click();
  fixture.detectChanges();
  return [...el.querySelectorAll<HTMLButtonElement>('[role="menu"] button')];
}

function item(items: HTMLButtonElement[], label: string): HTMLButtonElement {
  return items.find((b) => b.querySelector('.label')?.textContent?.trim() === label)!;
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

    expect(el.querySelector('#about-title ~ p')?.textContent).toContain('1.2.3');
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

    const items = openMenu(el, fixture, 'View');
    const radios = items.filter((b) => b.getAttribute('role') === 'menuitemradio');
    expect(radios.map((b) => b.querySelector('.label')?.textContent?.trim())).toEqual([
      'Same as the system',
      'Light',
      'Dark',
      'System language',
      'English',
      'Italiano',
    ]);
    item(items, 'English').click();
    await step(fixture);

    expect(chosen).toEqual(['en']);
    expect(loads).toBeGreaterThan(before);
  });

  it('applies the theme chosen in the configuration', async () => {
    await render(fakeCommands());

    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
  });

  it('switches the theme from the View menu at once and saves it', async () => {
    const saved: string[] = [];
    const { el, fixture } = await render(
      fakeCommands({
        setTheme: async (theme) => {
          saved.push(theme);
          return null;
        },
      }),
    );

    const items = openMenu(el, fixture, 'View');
    expect(item(items, 'Dark').getAttribute('aria-checked')).toBe('true');
    item(items, 'Light').click();
    await step(fixture);

    expect(saved).toEqual(['light']);
    expect(document.documentElement.getAttribute('data-theme')).toBe('light');
  });

  it('shows in the menus what cannot be done now as disabled, with its shortcut', async () => {
    const { el, fixture } = await render(fakeCommands());

    const query = openMenu(el, fixture, 'Query');
    expect(item(query, 'Run').disabled).toBe(true);
    expect(item(query, 'Run').textContent).toContain('Ctrl+Enter');
    const file = openMenu(el, fixture, 'File');
    expect(item(file, 'Save as CSV...').disabled).toBe(true);
    expect(item(file, 'Close database').disabled).toBe(true);
    expect(item(file, 'Open file...').disabled).toBe(false);
  });

  it('moves through the menu bar with the arrow keys and closes with Escape', async () => {
    const { el, fixture } = await render(fakeCommands());
    const tops = [...el.querySelectorAll<HTMLButtonElement>('[role="menubar"] [role="menuitem"]')];
    expect(tops.map((b) => b.textContent?.trim())).toEqual(['File', 'Query', 'View', 'Help']);
    // Only one top item is in the Tab order.
    expect(tops.filter((b) => b.tabIndex === 0)).toHaveLength(1);

    tops[0].dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    fixture.detectChanges();
    expect(document.activeElement).toBe(tops[1]);

    tops[1].dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    fixture.detectChanges();
    await settle();
    const menu = el.querySelector('[role="menu"]')!;
    expect(tops[1].getAttribute('aria-expanded')).toBe('true');
    menu.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    fixture.detectChanges();
    expect(el.querySelector('[role="menu"]')).toBeNull();
    expect(document.activeElement).toBe(tops[1]);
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

  it('closes a notice with its x, one at a time', async () => {
    const { el, fixture } = await render(
      openedWith([{ kind: 'not_encrypted' }, { kind: 'can_write', reasons: ['INSERT'] }]),
    );

    const closes = el.querySelectorAll<HTMLButtonElement>('.notices .close');
    expect(closes).toHaveLength(2);
    closes[0].click();
    fixture.detectChanges();

    const text = el.textContent ?? '';
    expect(text).not.toContain('Not encrypted');
    expect(text).toContain('This user can also write (INSERT)');
  });
});

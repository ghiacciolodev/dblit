import { TestBed } from '@angular/core/testing';

import { COMMANDS, Commands } from '../../core/ipc/commands';
import { SessionStore } from '../../core/session.store';
import { connection, fakeCommands, importPreview, opened, settle } from '../../testing/fixtures';
import { StartScreen } from './start-screen';

async function render(overrides: Partial<Commands> = {}) {
  const calls: string[] = [];
  TestBed.configureTestingModule({
    imports: [StartScreen],
    providers: [
      {
        provide: COMMANDS,
        useValue: fakeCommands({
          openConnection: async (id) => {
            calls.push(`open:${id}`);
            return fakeCommands().openConnection(id);
          },
          deleteConnection: async (id) => {
            calls.push(`delete:${id}`);
            return null;
          },
          ...overrides,
        }),
      },
    ],
  });
  const fixture = TestBed.createComponent(StartScreen);
  fixture.detectChanges();
  await settle();
  fixture.detectChanges();
  return { fixture, el: fixture.nativeElement as HTMLElement, calls };
}

function button(el: HTMLElement, text: string): HTMLButtonElement {
  const found = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === text);
  if (!found) {
    throw new Error(`no button "${text}"`);
  }
  return found;
}

describe('StartScreen', () => {
  it('imports a file after its preview, with the options changed', async () => {
    const reads: unknown[] = [];
    const imports: unknown[] = [];
    const { el, fixture } = await render({
      previewImport: async (options) => {
        reads.push(options);
        return { ...importPreview, header: options.header ?? true };
      },
      importFile: async (options) => {
        imports.push(options);
        return opened;
      },
    });

    button(el, 'Import file...').click();
    await settle();
    fixture.detectChanges();
    expect(el.textContent).toContain('Import a file');
    expect(el.querySelectorAll('tbody tr').length).toBe(2);
    expect(el.querySelector('th')?.textContent).toContain('BIGINT');

    const header = el.querySelector('input[type=checkbox]') as HTMLInputElement;
    header.checked = false;
    header.dispatchEvent(new Event('change'));
    await settle();
    fixture.detectChanges();
    const table = el.querySelector('input[type=text]') as HTMLInputElement;
    table.value = 'vendite';
    table.dispatchEvent(new Event('change'));
    button(el, 'Import').click();
    await settle();

    expect(reads).toEqual([{ delimiter: ',', header: false, sheet: null, table: 'sales' }]);
    expect(imports).toEqual([{ delimiter: ',', header: false, sheet: null, table: 'vendite' }]);
    expect(TestBed.inject(SessionStore).database()).toEqual(opened);
  });

  it('connects to a saved server', async () => {
    const { el, calls } = await render();

    button(el, connection.name).click();
    await settle();

    expect(calls).toEqual(['open:c1']);
    expect(TestBed.inject(SessionStore).database()?.name).toBe(connection.name);
  });

  it('asks twice before deleting a connection', async () => {
    const { el, fixture, calls } = await render();

    button(el, 'Delete').click();
    fixture.detectChanges();
    expect(calls).toEqual([]);
    button(el, 'Delete for good?').click();
    await settle();

    expect(calls).toEqual(['delete:c1']);
  });

  it('opens the form for a new connection', async () => {
    const { el, fixture } = await render();

    button(el, 'New connection...').click();
    fixture.detectChanges();

    expect(el.querySelector('app-connection-form')).not.toBeNull();
  });
});

import { TestBed } from '@angular/core/testing';

import { COMMANDS, Commands } from '../../core/ipc/commands';
import { SessionStore } from '../../core/session.store';
import { connection, fakeCommands, settle } from '../../testing/fixtures';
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

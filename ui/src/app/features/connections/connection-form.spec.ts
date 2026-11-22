import { TestBed } from '@angular/core/testing';

import { COMMANDS, Commands } from '../../core/ipc/commands';
import { ConnectionProfile } from '../../core/ipc/types';
import { connection, fakeCommands, serverInfo, settle } from '../../testing/fixtures';
import { ConnectionForm } from './connection-form';

function render(editing: ConnectionProfile | null, overrides: Partial<Commands> = {}) {
  const sent: { profile: ConnectionProfile; password: string | null }[] = [];
  TestBed.configureTestingModule({
    imports: [ConnectionForm],
    providers: [
      {
        provide: COMMANDS,
        useValue: fakeCommands({
          saveConnection: async (profile, password) => {
            sent.push({ profile: profile as ConnectionProfile, password });
            return { ...(profile as ConnectionProfile), id: 'saved-id' };
          },
          ...overrides,
        }),
      },
    ],
  });
  const fixture = TestBed.createComponent(ConnectionForm);
  fixture.componentRef.setInput('editing', editing);
  fixture.detectChanges();
  const el = fixture.nativeElement as HTMLElement;
  const type = (selector: string, value: string) => {
    const field = el.querySelector(selector) as HTMLInputElement | HTMLSelectElement;
    field.value = value;
    field.dispatchEvent(new Event(field.tagName === 'SELECT' ? 'change' : 'input'));
    fixture.detectChanges();
  };
  const click = (text: string) => {
    const found = [...el.querySelectorAll('button')].find((b) => b.textContent?.trim() === text);
    found?.click();
  };
  return { fixture, el, sent, type, click };
}

describe('ConnectionForm', () => {
  it('saves a new connection with its password once', async () => {
    const { fixture, sent, type, click } = render(null);
    let saved: unknown = null;
    fixture.componentInstance.saved.subscribe((event) => (saved = event));

    type('#c-name', 'Local');
    type('#c-db', 'shop');
    type('#c-user', 'reader');
    type('#c-password', 's3cret');
    click('Save and connect');
    await settle();

    expect(sent).toHaveLength(1);
    expect(sent[0].password).toBe('s3cret');
    expect(sent[0].profile.id).toBe('');
    expect(saved).toEqual(expect.objectContaining({ connect: true }));
  });

  it('keeps the stored password when the field is left alone', async () => {
    const { sent, click } = render(connection);

    click('Save');
    await settle();

    expect(sent[0].password).toBeNull();
    expect(sent[0].profile.id).toBe('c1');
  });

  it('switches the default port with the engine', () => {
    const { el, type } = render(null);

    type('#c-engine', 'mysql');

    expect((el.querySelector('#c-port') as HTMLInputElement).value).toBe('3306');
  });

  it('explains the TLS choice for remote hosts', () => {
    const { el, type } = render(null);

    type('#c-host', 'db.example.com');
    expect(el.textContent).toContain('encryption required');
    type('#c-tls', 'no_verify');
    expect(el.querySelector('.hint.danger')).not.toBeNull();
  });

  it('shows what a test found, including write access', async () => {
    const { el, fixture, click } = render(connection, {
      testConnection: async () => ({
        ...serverInfo,
        write_access: { can_write: true, reasons: ['INSERT'] },
      }),
    });

    click('Test');
    await settle();
    fixture.detectChanges();

    expect(el.textContent).toContain('version 17.2');
    expect(el.textContent).toContain('this user can write (INSERT)');
  });

  it('reports a failed test', async () => {
    const { el, fixture, click } = render(connection, {
      testConnection: async () => {
        throw { code: 'connect_failed', message: 'password authentication failed' };
      },
    });

    click('Test');
    await settle();
    fixture.detectChanges();

    expect(el.textContent).toContain('password authentication failed');
  });
});

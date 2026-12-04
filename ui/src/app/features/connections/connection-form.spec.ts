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

  it('offers to connect without encryption only after the server refused it, on a click', async () => {
    const modes: string[] = [];
    const { el, fixture, click } = render(connection, {
      testConnection: async (profile) => {
        modes.push(profile.tls.mode);
        if (profile.tls.mode !== 'disabled') {
          throw {
            code: 'tls_unavailable',
            message:
              'the server does not offer encryption; to connect anyway, set Encryption to No encryption: queries, results and the password then travel in clear text',
          };
        }
        return serverInfo;
      },
    });

    click('Test');
    await settle();
    fixture.detectChanges();
    expect(el.textContent).toContain('does not offer encryption');
    expect(modes).toEqual(['auto']);

    click('Connect without encryption');
    await settle();
    fixture.detectChanges();
    expect(modes).toEqual(['auto', 'disabled']);
    expect((el.querySelector('#c-tls') as HTMLSelectElement).value).toBe('disabled');
    expect(el.textContent).toContain('version 17.2');
  });

  it('offers to skip verification when the certificate is not trusted', async () => {
    const { el, fixture, click } = render(connection, {
      testConnection: async () => {
        throw {
          code: 'certificate_untrusted',
          message:
            "the server's certificate could not be verified: it is not signed by an authority this computer knows; if you trust this server, set Encryption to Encrypt without verifying",
        };
      },
    });

    click('Test');
    await settle();
    fixture.detectChanges();

    expect(el.textContent).toContain('not signed by an authority');
    const offer = [...el.querySelectorAll('button')].find(
      (b) => b.textContent?.trim() === 'Encrypt without verifying',
    );
    expect(offer).toBeDefined();
    expect(el.textContent).not.toContain('Connect without encryption');
  });

  it('saves a tunnel through an SSH bastion with its passphrase', async () => {
    const secrets: (string | null)[] = [];
    const { el, fixture, sent, type, click } = render(connection, {
      saveConnection: async (profile, password, sshSecret) => {
        sent.push({ profile: profile as ConnectionProfile, password });
        secrets.push(sshSecret);
        return profile as ConnectionProfile;
      },
      pickCertificate: async () => 'C:/keys/id_ed25519',
    });

    const enable = el.querySelector('details.advanced input[type=checkbox]') as HTMLInputElement;
    enable.click();
    fixture.detectChanges();
    type('#ssh-host', 'bastion.example.com');
    type('#ssh-user', 'dev');
    type('#ssh-auth', 'key_file');
    click('Choose...');
    await settle();
    fixture.detectChanges();
    type('#ssh-secret', 'phrase');
    click('Save');
    await settle();

    expect(sent[0].profile.ssh).toEqual({
      host: 'bastion.example.com',
      port: 22,
      user: 'dev',
      auth: { kind: 'key_file', path: 'C:/keys/id_ed25519' },
    });
    expect(secrets).toEqual(['phrase']);
  });

  it('trusts an unknown bastion key only after showing it, then tests again', async () => {
    let known = false;
    const trusted: string[] = [];
    const { el, fixture, click } = render(connection, {
      testConnection: async () => {
        if (!known) {
          throw {
            code: 'host_key_unknown',
            message: 'the SSH host bastion is not known; its key fingerprint is SHA256:abc+/123=',
          };
        }
        return serverInfo;
      },
      trustHostKey: async (fingerprint) => {
        trusted.push(fingerprint);
        known = true;
        return { host: 'bastion', port: 22, fingerprint };
      },
    });

    click('Test');
    await settle();
    fixture.detectChanges();
    expect(el.textContent).toContain('SHA256:abc+/123=');
    expect(trusted).toEqual([]);

    click('Trust this key and test again');
    await settle();
    fixture.detectChanges();
    expect(trusted).toEqual(['SHA256:abc+/123=']);
    expect(el.textContent).toContain('version 17.2');
  });
});

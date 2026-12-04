import {
  ChangeDetectionStrategy,
  Component,
  OnInit,
  computed,
  inject,
  input,
  output,
  signal,
} from '@angular/core';

import {
  ConnectionsStore,
  DEFAULT_PORTS,
  TestState,
  emptyProfile,
} from '../../core/connections.store';
import { ConnectionProfile, SshAuth, TlsMode, errorMessage } from '../../core/ipc/types';

type CertificateField = 'ca_file' | 'client_cert_file' | 'client_key_file';

const LOCAL_HOSTS = new Set(['localhost', '127.0.0.1', '::1', '[::1]']);

const CERTIFICATE_FIELDS: readonly { key: CertificateField; label: string }[] = [
  { key: 'ca_file', label: $localize`:@@connection.caFile:CA certificate` },
  { key: 'client_cert_file', label: $localize`:@@connection.clientCert:Client certificate` },
  { key: 'client_key_file', label: $localize`:@@connection.clientKey:Client key` },
];

/** Creates or edits a server connection. The password goes to the system keychain on save. */
@Component({
  selector: 'app-connection-form',
  templateUrl: './connection-form.html',
  styleUrl: './connection-form.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ConnectionForm implements OnInit {
  /** The profile to edit, or null for a new one. */
  readonly editing = input<ConnectionProfile | null>(null);
  readonly saved = output<{ profile: ConnectionProfile; connect: boolean }>();
  readonly cancelled = output<void>();

  private readonly connections = inject(ConnectionsStore);

  protected readonly certificateFields = CERTIFICATE_FIELDS;
  protected readonly unchanged = $localize`:@@connection.passwordKeep:Unchanged`;
  protected readonly notSet = $localize`:@@connection.notSet:not set`;
  protected readonly draft = signal<ConnectionProfile>(emptyProfile());
  /** Null until typed: an untouched field keeps the saved password. */
  protected readonly password = signal<string | null>(null);
  /** The SSH password or key passphrase; null keeps the saved one, like the password. */
  protected readonly sshSecret = signal<string | null>(null);
  protected readonly test = signal<TestState>({ status: 'idle' });
  protected readonly saving = signal(false);
  protected readonly saveError = signal<string | null>(null);

  protected readonly isLocal = computed(() => LOCAL_HOSTS.has(this.draft().host.trim()));
  protected readonly isNew = computed(() => this.draft().id === '');
  protected readonly canSave = computed(() => {
    const d = this.draft();
    const ssh =
      d.ssh === null ||
      (d.ssh.host.trim() !== '' &&
        d.ssh.user.trim() !== '' &&
        d.ssh.port > 0 &&
        (d.ssh.auth.kind !== 'key_file' || d.ssh.auth.path.trim() !== ''));
    return (
      [d.name, d.host, d.database, d.username].every((v) => v.trim() !== '') && d.port > 0 && ssh
    );
  });

  protected setSshEnabled(on: boolean): void {
    this.draft.update((d) => ({
      ...d,
      ssh: on ? { host: '', port: 22, user: '', auth: { kind: 'agent' } } : null,
    }));
    this.test.set({ status: 'idle' });
  }

  protected setSsh(field: 'host' | 'user', value: string): void {
    this.draft.update((d) => (d.ssh ? { ...d, ssh: { ...d.ssh, [field]: value } } : d));
    this.test.set({ status: 'idle' });
  }

  protected setSshPort(value: string): void {
    const port = Number.parseInt(value, 10);
    this.draft.update((d) =>
      d.ssh
        ? {
            ...d,
            ssh: { ...d.ssh, port: Number.isInteger(port) && port > 0 && port < 65536 ? port : 0 },
          }
        : d,
    );
  }

  protected setSshAuth(kind: SshAuth['kind']): void {
    const auth: SshAuth = kind === 'key_file' ? { kind, path: '' } : { kind };
    this.draft.update((d) => (d.ssh ? { ...d, ssh: { ...d.ssh, auth } } : d));
    this.test.set({ status: 'idle' });
  }

  protected async pickSshKey(): Promise<void> {
    const path = await this.connections.pickCertificate();
    if (path) {
      this.draft.update((d) =>
        d.ssh ? { ...d, ssh: { ...d.ssh, auth: { kind: 'key_file', path } } } : d,
      );
      this.test.set({ status: 'idle' });
    }
  }

  /** After the user compared the fingerprint with the server's own: record it and test again. */
  protected async trust(fingerprint: string): Promise<void> {
    try {
      await this.connections.trustHostKey(fingerprint);
      await this.runTest();
    } catch (error) {
      this.test.set({
        status: 'failed',
        message: errorMessage(error),
        fingerprint: null,
        code: null,
      });
    }
  }

  ngOnInit(): void {
    const editing = this.editing();
    if (editing) {
      this.draft.set(structuredClone(editing));
    }
  }

  protected set<K extends keyof ConnectionProfile>(field: K, value: ConnectionProfile[K]): void {
    this.draft.update((d) => ({ ...d, [field]: value }));
    this.test.set({ status: 'idle' });
  }

  protected text(event: Event): string {
    return (event.target as HTMLInputElement | HTMLSelectElement).value;
  }

  protected setEngine(engine: ConnectionProfile['engine']): void {
    this.draft.update((d) => ({
      ...d,
      engine,
      // Follow the engine's usual port unless the user typed a different one.
      port: d.port === DEFAULT_PORTS[d.engine] ? DEFAULT_PORTS[engine] : d.port,
    }));
    this.test.set({ status: 'idle' });
  }

  protected setPort(value: string): void {
    const port = Number.parseInt(value, 10);
    this.set('port', Number.isInteger(port) && port > 0 && port < 65536 ? port : 0);
  }

  protected setTlsMode(mode: TlsMode): void {
    this.draft.update((d) => ({ ...d, tls: { ...d.tls, mode } }));
    this.test.set({ status: 'idle' });
  }

  protected setPassword(value: string): void {
    this.password.set(value);
    this.test.set({ status: 'idle' });
  }

  protected async pick(field: CertificateField): Promise<void> {
    const path = await this.connections.pickCertificate();
    if (path) {
      this.draft.update((d) => ({ ...d, tls: { ...d.tls, [field]: path } }));
      this.test.set({ status: 'idle' });
    }
  }

  protected clear(field: CertificateField): void {
    this.draft.update((d) => ({ ...d, tls: { ...d.tls, [field]: null } }));
  }

  /**
   * The encryption setting the last failure points to, applied and tested at once. Only on the
   * user's click: dblit never lowers the protection by itself.
   */
  protected async relaxTls(mode: TlsMode): Promise<void> {
    this.setTlsMode(mode);
    await this.runTest();
  }

  protected async runTest(): Promise<void> {
    this.test.set({ status: 'testing' });
    this.test.set(await this.connections.test(this.draft(), this.password(), this.sshSecret()));
  }

  protected async save(connect: boolean): Promise<void> {
    this.saving.set(true);
    this.saveError.set(null);
    try {
      const profile = await this.connections.save(this.draft(), this.password(), this.sshSecret());
      this.password.set(null);
      this.sshSecret.set(null);
      this.saved.emit({ profile, connect });
    } catch (error) {
      this.saveError.set(errorMessage(error));
    } finally {
      this.saving.set(false);
    }
  }

  protected fileName(path: string | null): string {
    return path ? (path.split(/[\\/]/).pop() ?? path) : '';
  }
}

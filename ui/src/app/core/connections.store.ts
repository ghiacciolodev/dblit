import { Injectable, inject, signal } from '@angular/core';

import { COMMANDS } from './ipc/commands';
import { ConnectionProfile, ServerInfo, errorCode, errorMessage } from './ipc/types';

export type TestState =
  | { status: 'idle' }
  | { status: 'testing' }
  | { status: 'ok'; info: ServerInfo }
  | { status: 'failed'; message: string; fingerprint: string | null; code: string | null };

/**
 * The fingerprint of an SSH bastion whose key is not recorded yet, from the error that refused
 * it; null for any other error.
 */
export function unknownHostFingerprint(error: unknown): string | null {
  if (errorCode(error) !== 'host_key_unknown') {
    return null;
  }
  return /SHA256:[A-Za-z0-9+/=]+/.exec(errorMessage(error))?.[0] ?? null;
}

@Injectable({ providedIn: 'root' })
export class ConnectionsStore {
  private readonly commands = inject(COMMANDS);

  readonly list = signal<ConnectionProfile[]>([]);
  readonly error = signal<string | null>(null);

  async load(): Promise<void> {
    try {
      this.list.set(await this.commands.listConnections());
    } catch (error) {
      this.error.set(errorMessage(error));
    }
  }

  /**
   * `password`: null keeps the saved one, '' removes it, anything else replaces it. It is sent
   * once and never stored in the interface.
   */
  async save(
    profile: ConnectionProfile,
    password: string | null,
    sshSecret: string | null = null,
  ): Promise<ConnectionProfile> {
    const saved = await this.commands.saveConnection(profile, password, sshSecret);
    await this.load();
    return saved;
  }

  async remove(id: string): Promise<void> {
    try {
      await this.commands.deleteConnection(id);
      await this.load();
    } catch (error) {
      this.error.set(errorMessage(error));
    }
  }

  async test(
    profile: ConnectionProfile,
    password: string | null,
    sshSecret: string | null = null,
  ): Promise<TestState> {
    try {
      return {
        status: 'ok',
        info: await this.commands.testConnection(profile, password, sshSecret),
      };
    } catch (error) {
      return {
        status: 'failed',
        message: errorMessage(error),
        fingerprint: unknownHostFingerprint(error),
        code: errorCode(error),
      };
    }
  }

  /** Records the bastion key the last connection found unknown, once the user compared it. */
  async trustHostKey(fingerprint: string): Promise<void> {
    await this.commands.trustHostKey(fingerprint);
  }

  pickCertificate(): Promise<string | null> {
    return this.commands.pickCertificate();
  }
}

export function emptyProfile(): ConnectionProfile {
  return {
    id: '',
    name: '',
    engine: 'postgres',
    host: 'localhost',
    port: 5432,
    database: '',
    username: '',
    tls: { mode: 'auto', ca_file: null, client_cert_file: null, client_key_file: null },
    ssh: null,
  };
}

export const DEFAULT_PORTS: Record<ConnectionProfile['engine'], number> = {
  postgres: 5432,
  mysql: 3306,
};

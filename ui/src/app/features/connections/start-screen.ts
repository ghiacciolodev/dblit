import { ChangeDetectionStrategy, Component, OnInit, inject, signal } from '@angular/core';

import { ConnectionsStore } from '../../core/connections.store';
import { COMMANDS } from '../../core/ipc/commands';
import { ConnectionProfile, ImportPreview, errorMessage } from '../../core/ipc/types';
import { SessionStore } from '../../core/session.store';
import { ConnectionForm } from './connection-form';
import { ImportForm } from './import-form';

/** What shows when nothing is open: files on one side, saved servers on the other. */
@Component({
  selector: 'app-start-screen',
  imports: [ConnectionForm, ImportForm],
  templateUrl: './start-screen.html',
  styleUrl: './start-screen.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class StartScreen implements OnInit {
  protected readonly session = inject(SessionStore);
  protected readonly connections = inject(ConnectionsStore);

  /** 'new', a profile being edited, or null when the list shows. */
  protected readonly form = signal<'new' | ConnectionProfile | null>(null);
  /** The file picked for import, while its preview shows. */
  protected readonly importing = signal<ImportPreview | null>(null);
  private readonly commands = inject(COMMANDS);

  /** Id waiting for a second click to confirm deletion. */
  protected readonly confirmDelete = signal<string | null>(null);

  ngOnInit(): void {
    void this.connections.load();
  }

  protected async pickImport(): Promise<void> {
    this.session.error.set(null);
    try {
      this.importing.set(await this.commands.pickImportFile());
    } catch (error) {
      this.session.error.set(errorMessage(error));
    }
  }

  protected fileName(path: string): string {
    return path.split(/[\\/]/).pop() ?? path;
  }

  protected editing(): ConnectionProfile | null {
    const form = this.form();
    return form === 'new' ? null : form;
  }

  protected async onSaved(event: { profile: ConnectionProfile; connect: boolean }): Promise<void> {
    this.form.set(null);
    if (event.connect) {
      await this.session.openConnection(event.profile.id);
    }
  }

  protected async remove(profile: ConnectionProfile): Promise<void> {
    if (this.confirmDelete() !== profile.id) {
      this.confirmDelete.set(profile.id);
      return;
    }
    this.confirmDelete.set(null);
    await this.connections.remove(profile.id);
  }
}

import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  OnInit,
  inject,
  signal,
} from '@angular/core';

import { ConnectionsStore } from '../../core/connections.store';
import { COMMANDS } from '../../core/ipc/commands';
import { ConnectionProfile, ImportPreview, errorMessage } from '../../core/ipc/types';
import { SessionStore } from '../../core/session.store';
import { UiCommands } from '../../core/ui-commands';
import { Icon } from '../../shared/icon';
import { Logo } from '../../shared/logo';
import { ConnectionForm } from './connection-form';
import { ImportForm } from './import-form';

/** What shows when nothing is open: files on one side, saved servers on the other. */
@Component({
  selector: 'app-start-screen',
  imports: [ConnectionForm, ImportForm, Icon, Logo],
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

  private readonly ui = inject(UiCommands);

  constructor() {
    this.ui.register(
      {
        'start.import': () => this.pickImport(),
        'start.newConnection': () => this.form.set('new'),
      },
      inject(DestroyRef),
    );
  }

  ngOnInit(): void {
    void this.connections.load();
    // Chosen from the menu while a database was open: it closed, and the screen opens on it.
    const pending = this.ui.pendingStart();
    this.ui.pendingStart.set(null);
    if (pending === 'newConnection') {
      this.form.set('new');
    } else if (pending === 'import') {
      void this.pickImport();
    }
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

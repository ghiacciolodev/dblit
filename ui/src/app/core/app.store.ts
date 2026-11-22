import { Injectable, computed, inject, signal } from '@angular/core';

import { COMMANDS } from './ipc/commands';
import { AppInfo, ConfigSnapshot, Theme } from './ipc/types';

@Injectable({ providedIn: 'root' })
export class AppStore {
  private readonly commands = inject(COMMANDS);

  readonly info = signal<AppInfo | null>(null);
  readonly snapshot = signal<ConfigSnapshot | null>(null);
  readonly loadError = signal<string | null>(null);

  readonly theme = computed<Theme>(() => this.snapshot()?.config.general.theme ?? 'system');
  readonly warnings = computed(() => this.snapshot()?.warnings ?? []);

  async load(): Promise<void> {
    try {
      const [info, snapshot] = await Promise.all([
        this.commands.appInfo(),
        this.commands.getConfig(),
      ]);
      this.info.set(info);
      this.snapshot.set(snapshot);
      this.loadError.set(null);
    } catch (error) {
      // Outside Tauri (plain `ng serve` in a browser) every command fails; show it instead of a
      // blank window.
      this.loadError.set(error instanceof Error ? error.message : String(error));
    }
  }
}

import { Injectable, computed, inject, signal } from '@angular/core';

import { CHANNELS } from './assistant.store';
import { COMMANDS, Commands } from './ipc/commands';
import { AppInfo, ConfigSnapshot, Language, Theme, UpdateInfo, errorMessage } from './ipc/types';

@Injectable({ providedIn: 'root' })
export class AppStore {
  private readonly commands = inject(COMMANDS);
  private readonly channel = inject(CHANNELS);

  /** A newer version on the releases, found at start. */
  readonly update = signal<UpdateInfo | null>(null);
  /** Percentage downloaded while installing; null when not installing. */
  readonly installing = signal<number | null>(null);
  readonly updateError = signal<string | null>(null);

  readonly info = signal<AppInfo | null>(null);
  readonly snapshot = signal<ConfigSnapshot | null>(null);
  readonly loadError = signal<string | null>(null);

  /** Chosen in this session from the View menu, before the configuration is read again. */
  private readonly chosenTheme = signal<Theme | null>(null);
  readonly theme = computed<Theme>(
    () => this.chosenTheme() ?? this.snapshot()?.config.general.theme ?? 'system',
  );
  /** The language chosen in the configuration; `system` follows the operating system. */
  readonly language = computed<Language>(
    () => this.snapshot()?.config.general.language ?? 'system',
  );
  readonly warnings = computed(() => this.snapshot()?.warnings ?? []);

  /** Applies the theme at once and saves it; on failure the previous one comes back. */
  async setTheme(theme: Theme): Promise<void> {
    const before = this.chosenTheme();
    this.chosenTheme.set(theme);
    try {
      await this.commands.setTheme(theme);
    } catch (error) {
      this.chosenTheme.set(before);
      throw error;
    }
  }

  /** Looks for a newer version. Offline or with updates off this quietly finds nothing. */
  async checkUpdate(): Promise<void> {
    try {
      this.update.set(await this.commands.checkUpdate());
    } catch {
      this.update.set(null);
    }
  }

  /** Downloads, verifies and installs the update; the app restarts when it is done. */
  async installUpdate(): Promise<void> {
    const channel = this.channel<number>();
    channel.onmessage = (percent) => this.installing.set(percent);
    this.installing.set(0);
    this.updateError.set(null);
    try {
      await this.commands.installUpdate(channel as Parameters<Commands['installUpdate']>[0]);
    } catch (error) {
      this.updateError.set(errorMessage(error));
    } finally {
      this.installing.set(null);
    }
  }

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

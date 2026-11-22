import { InjectionToken } from '@angular/core';

import { commands } from './bindings';

export type Commands = typeof commands;

/**
 * The generated commands behind a token, so components never import Tauri directly and tests can
 * provide a fake without a running backend.
 */
export const COMMANDS = new InjectionToken<Commands>('dblit commands', {
  providedIn: 'root',
  factory: () => commands,
});

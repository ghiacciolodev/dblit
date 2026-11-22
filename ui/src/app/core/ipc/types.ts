// The bindings export a Serialize and a Deserialize shape for each type. Data coming from Rust is
// always the Serialize shape, so the rest of the app uses these names.
export type {
  AppInfo,
  Column,
  CommandError,
  ConfigSnapshot_Serialize as ConfigSnapshot,
  ConfigWarning_Serialize as ConfigWarning,
  Diagnostic_Serialize as Diagnostic,
  OpenedDatabase_Serialize as OpenedDatabase,
  QueryFootprint_Serialize as QueryFootprint,
  Relation,
  Schema_Serialize as Schema,
  Table_Serialize as Table,
  TableUse_Serialize as TableUse,
  Theme,
} from './bindings';

/** Commands reject with a CommandError; anything else is a Tauri-level failure. */
export function errorMessage(error: unknown): string {
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return String((error as { message: unknown }).message);
  }
  return String(error);
}

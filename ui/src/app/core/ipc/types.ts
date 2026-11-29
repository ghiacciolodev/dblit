import { backendText } from '../backend-text';

// The bindings export a Serialize and a Deserialize shape for some types. Data coming from Rust
// is always the Serialize shape, so the rest of the app uses these names.
export type {
  Answer_Serialize as Answer,
  ApiPreset,
  ApiService,
  AppInfo,
  AssistantStatus_Serialize as AssistantStatus,
  Cell,
  CellKind,
  Column,
  ColumnRole,
  ColumnUse,
  CommandError,
  ConfigSnapshot_Serialize as ConfigSnapshot,
  ConfigWarning_Serialize as ConfigWarning,
  ConnectionProfile_Serialize as ConnectionProfile,
  ConnectionWarning,
  DescribeProgress,
  Description,
  DbKind,
  Decision,
  Diagnostic_Serialize as Diagnostic,
  HistoryEntry_Serialize as HistoryEntry,
  Language,
  ImportOptions_Deserialize as ImportOptions,
  ImportPreview_Serialize as ImportPreview,
  JoinUse_Serialize as JoinUse,
  LocalModel_Serialize as LocalModel,
  Note_Serialize as Note,
  OpenedDatabase_Serialize as OpenedDatabase,
  ProviderChoice,
  ProviderKind,
  PullProgress_Serialize as PullProgress,
  QueryFootprint_Serialize as QueryFootprint,
  QueryResult,
  RecentSource,
  Relation_Serialize as Relation,
  ResultColumn,
  Schema_Serialize as Schema,
  ServerEngine,
  ServerInfo,
  SshAuth,
  SshSettings,
  Severity,
  Step,
  Table_Serialize as Table,
  TablePosition,
  TableUse_Serialize as TableUse,
  Theme,
  TlsMode,
  UpdateInfo,
} from './bindings';

/**
 * Commands reject with a CommandError; anything else is a Tauri-level failure. The backend
 * writes in English, so its fixed messages are put in the interface language here.
 */
export function errorMessage(error: unknown): string {
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return backendText(String((error as { message: unknown }).message));
  }
  return String(error);
}

export function errorCode(error: unknown): string | null {
  if (typeof error === 'object' && error !== null && 'code' in error) {
    return String((error as { code: unknown }).code);
  }
  return null;
}

/**
 * Stable key of a relation, identical to `Relation::key` in Rust, used to remember decisions on
 * inferred relations.
 */
export function relationKey(r: {
  from_table: string;
  from_columns: string[];
  to_table: string;
  to_columns: string[];
}): string {
  return `${r.from_table}(${r.from_columns.join(',')})>${r.to_table}(${r.to_columns.join(',')})`.toLowerCase();
}

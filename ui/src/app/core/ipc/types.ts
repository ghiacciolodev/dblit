// The bindings export a Serialize and a Deserialize shape for each type. Data coming from Rust is
// always the Serialize shape, so the rest of the app uses these names.
export type {
  AppInfo,
  ConfigSnapshot_Serialize as ConfigSnapshot,
  ConfigWarning_Serialize as ConfigWarning,
  Theme,
} from './bindings';

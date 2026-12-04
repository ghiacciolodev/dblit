/**
 * The backend writes its messages in English: the core is shared with the command line, and
 * many messages wrap text that comes from a database server. Here each fixed message is matched
 * by its English template and rendered again through `$localize`, so the Italian build shows it
 * in Italian. The parts in braces are values (a table name, a server's own message) and pass
 * through unchanged; `t` translates a part that is itself one of these messages.
 *
 * A test in crates/app reads the templates below and fails when a Rust error message has none,
 * so a new message cannot reach the interface untranslated unnoticed.
 */
type Render = (parts: string[], t: (text: string) => string) => string;

/** Names of the connection fields that the profile checks quote in their messages. */
function field(name: string): string {
  switch (name) {
    case 'name':
      return $localize`:@@backend.field.name:name`;
    case 'host':
      return $localize`:@@backend.field.host:host`;
    case 'database':
      return $localize`:@@backend.field.database:database`;
    case 'user':
      return $localize`:@@backend.field.user:user`;
    case 'SSH host':
      return $localize`:@@backend.field.sshHost:SSH host`;
    case 'SSH user':
      return $localize`:@@backend.field.sshUser:SSH user`;
    case 'CA certificate':
      return $localize`:@@backend.field.ca:CA certificate`;
    case 'client certificate':
      return $localize`:@@backend.field.clientCert:client certificate`;
    case 'client key':
      return $localize`:@@backend.field.clientKey:client key`;
    default:
      return name;
  }
}

const TEMPLATES: readonly (readonly [string, Render])[] = [
  // The guard: why a query is not run.
  ['the query is empty', () => $localize`:@@backend.guard.empty:the query is empty`],
  [
    'the query does not parse: {message}',
    ([m]) => $localize`:@@backend.guard.parse:the query does not parse: ${m}:detail:`,
  ],
  [
    'only one statement can run at a time',
    () => $localize`:@@backend.guard.multiple:only one statement can run at a time`,
  ],
  [
    'only queries that read data can run; this is a {statement} statement',
    ([s]) =>
      $localize`:@@backend.guard.write:only queries that read data can run; this is a ${s}:statement: statement`,
  ],
  [
    'SELECT ... INTO writes a new table and cannot run',
    () => $localize`:@@backend.guard.selectInto:SELECT ... INTO writes a new table and cannot run`,
  ],
  [
    'row locking (FOR UPDATE, FOR SHARE) needs write access and cannot run',
    () =>
      $localize`:@@backend.guard.locking:row locking (FOR UPDATE, FOR SHARE) needs write access and cannot run`,
  ],
  [
    'the function {name} can reach files, the network or the database engine itself',
    ([n]) =>
      $localize`:@@backend.guard.function:the function ${n}:name: can reach files, the network or the database engine itself`,
  ],
  [
    'reading a file by name in FROM is not allowed; import the file instead',
    () =>
      $localize`:@@backend.guard.fileRead:reading a file by name in FROM is not allowed; import the file instead`,
  ],
  [
    'the query could not be prepared safely for execution',
    () => $localize`:@@backend.guard.prepare:the query could not be prepared safely for execution`,
  ],
  [
    'MySQL comments starting with ! are executed by the server and are not allowed',
    () =>
      $localize`:@@backend.guard.mysqlComment:MySQL comments starting with ! are executed by the server and are not allowed`,
  ],
  ['the query is too long', () => $localize`:@@backend.query.tooLong:the query is too long`],

  // Running queries.
  ['the query was cancelled', () => $localize`:@@backend.exec.cancelled:the query was cancelled`],
  [
    'the query took longer than {0} and was stopped',
    ([d]) =>
      $localize`:@@backend.exec.timeout:the query took longer than ${d}:duration: and was stopped`,
  ],
  [
    'the query stopped unexpectedly',
    () => $localize`:@@backend.exec.interrupted:the query stopped unexpectedly`,
  ],
  [
    'the server estimates this query at {cost}, above the threshold of {threshold} set in limits.explain_cost_threshold',
    ([c, th]) =>
      $localize`:@@backend.exec.cost:the server estimates this query at ${c}:cost:, above the threshold of ${th}:threshold: set in limits.explain_cost_threshold`,
  ],
  ['cancelled', () => $localize`:@@backend.cancelled:cancelled`],

  // Opening files and reading the schema.
  ['no database is open', () => $localize`:@@backend.open.none:no database is open`],
  [
    'cannot read {path}: {source}',
    ([p, s]) => $localize`:@@backend.open.read:cannot read ${p}:path:: ${s}:detail:`,
  ],
  [
    '{0} is not a SQLite or DuckDB database',
    ([p]) => $localize`:@@backend.open.notDatabase:${p}:path: is not a SQLite or DuckDB database`,
  ],
  [
    'SQLite could not open the file: {0}',
    ([d]) => $localize`:@@backend.open.sqlite:SQLite could not open the file: ${d}:detail:`,
  ],
  [
    'DuckDB could not open the file: {0}',
    ([d]) => $localize`:@@backend.open.duckdb:DuckDB could not open the file: ${d}:detail:`,
  ],
  [
    'opening the file was interrupted',
    () => $localize`:@@backend.open.interrupted:opening the file was interrupted`,
  ],
  [
    'this file is not in the recent list',
    () => $localize`:@@backend.open.notRecent:this file is not in the recent list`,
  ],
  [
    'reading the database catalog failed: {0}',
    ([d]) => $localize`:@@backend.schema.catalog:reading the database catalog failed: ${d}:detail:`,
  ],
  [
    'reading the DuckDB catalog failed: {0}',
    ([d]) => $localize`:@@backend.schema.duckdb:reading the DuckDB catalog failed: ${d}:detail:`,
  ],
  [
    'the catalog query was interrupted',
    () => $localize`:@@backend.schema.interrupted:the catalog query was interrupted`,
  ],
  [
    'the schema lock was poisoned',
    () => $localize`:@@backend.schema.lock:the schema could not be read after an earlier failure`,
  ],
  ['invalid table position', () => $localize`:@@backend.schema.position:invalid table position`],
  [
    'no inferred relation with this key',
    () => $localize`:@@backend.schema.relation:no inferred relation with this key`,
  ],
  ['invalid note', () => $localize`:@@backend.notes.invalid:invalid note`],

  // Connections and their checks.
  ['unknown connection', () => $localize`:@@backend.connect.unknown:unknown connection`],
  [
    '{0} is required',
    ([f]) => $localize`:@@backend.connect.required:${field(f)}:field: is required`,
  ],
  ['{0} is too long', ([f]) => $localize`:@@backend.connect.long:${field(f)}:field: is too long`],
  [
    '{0} contains control characters',
    ([f]) => $localize`:@@backend.connect.control:${field(f)}:field: contains control characters`,
  ],
  [
    '{0}: file not found',
    ([f]) => $localize`:@@backend.connect.fileMissing:${field(f)}:field:: file not found`,
  ],
  [
    'host cannot contain spaces',
    () => $localize`:@@backend.connect.hostSpaces:host cannot contain spaces`,
  ],
  [
    'port must be between 1 and 65535',
    () => $localize`:@@backend.connect.port:port must be between 1 and 65535`,
  ],
  [
    'a client certificate needs its key, and the other way round',
    () =>
      $localize`:@@backend.connect.certPair:a client certificate needs its key, and the other way round`,
  ],

  // SSH tunnels.
  [
    'the server does not offer encryption; to connect anyway, set Encryption to No encryption: queries, results and the password then travel in clear text',
    () =>
      $localize`:@@backend.tls.unavailable:the server does not offer encryption; to connect anyway, set Encryption to No encryption: queries, results and the password then travel in clear text`,
  ],
  [
    "the server's certificate could not be verified: {0}; if you trust this server, set Encryption to Encrypt without verifying",
    ([reason], t) =>
      $localize`:@@backend.tls.untrusted:the server's certificate could not be verified: ${t(reason)}:reason:; if you trust this server, set Encryption to Encrypt without verifying`,
  ],
  [
    'it is not signed by an authority this computer knows',
    () =>
      $localize`:@@backend.tls.unknownIssuer:it is not signed by an authority this computer knows`,
  ],
  [
    'it was issued for another host name',
    () => $localize`:@@backend.tls.wrongName:it was issued for another host name`,
  ],
  ['it has expired', () => $localize`:@@backend.tls.expired:it has expired`],
  ['it is not valid yet', () => $localize`:@@backend.tls.notYet:it is not valid yet`],
  ['it has been revoked', () => $localize`:@@backend.tls.revoked:it has been revoked`],
  ['it is not valid', () => $localize`:@@backend.tls.invalid:it is not valid`],
  [
    'the SSH host {host} is not known; its key fingerprint is {fingerprint}',
    ([h, f]) =>
      $localize`:@@backend.ssh.unknown:the SSH host ${h}:host: is not known; its key fingerprint is ${f}:fingerprint:`,
  ],
  [
    'the SSH host key of {host} has changed since it was recorded: the connection is blocked, as someone may be intercepting it. If the server was reinstalled, remove its line from known_hosts.',
    ([h]) =>
      $localize`:@@backend.ssh.changed:the SSH host key of ${h}:host: has changed since it was recorded: the connection is blocked, as someone may be intercepting it. If the server was reinstalled, remove its line from known_hosts.`,
  ],
  [
    'the SSH server {host} refused the login: {reason}',
    ([h, r], t) =>
      $localize`:@@backend.ssh.refused:the SSH server ${h}:host: refused the login: ${t(r)}:reason:`,
  ],
  [
    'the SSH server {host} cannot be reached: {reason}',
    ([h, r], t) =>
      $localize`:@@backend.ssh.unreachable:the SSH server ${h}:host: cannot be reached: ${t(r)}:reason:`,
  ],
  ['no such host key to trust', () => $localize`:@@backend.ssh.noKey:no such host key to trust`],
  ['the SSH host is empty', () => $localize`:@@backend.ssh.hostEmpty:the SSH host is empty`],
  ['the SSH user is empty', () => $localize`:@@backend.ssh.userEmpty:the SSH user is empty`],
  [
    'the SSH port must be between 1 and 65535',
    () => $localize`:@@backend.ssh.port:the SSH port must be between 1 and 65535`,
  ],
  [
    'choose the private key file',
    () => $localize`:@@backend.ssh.chooseKey:choose the private key file`,
  ],
  [
    'SSH host certificates are not supported yet',
    () => $localize`:@@backend.ssh.certificates:SSH host certificates are not supported yet`,
  ],
  [
    'no local port for the tunnel: {0}',
    ([d]) => $localize`:@@backend.ssh.port.local:no local port for the tunnel: ${d}:detail:`,
  ],
  [
    'the key {path} cannot be read: {0}',
    ([p, d]) => $localize`:@@backend.ssh.keyRead:the key ${p}:path: cannot be read: ${d}:detail:`,
  ],
  ['no answer in time', () => $localize`:@@backend.ssh.timeout:no answer in time`],
  ['no password is saved', () => $localize`:@@backend.ssh.noPassword:no password is saved`],
  [
    'no accepted key or password',
    () => $localize`:@@backend.ssh.noAuth:no accepted key or password`,
  ],

  // Importing files and exporting results.
  [
    '{0} files cannot be imported; CSV, TSV, Parquet, xlsx, xls and ods can',
    ([k]) =>
      $localize`:@@backend.import.kind:${k}:kind: files cannot be imported; CSV, TSV, Parquet, xlsx, xls and ods can`,
  ],
  [
    'the delimiter must be a single character',
    () => $localize`:@@backend.import.delimiter:the delimiter must be a single character`,
  ],
  [
    'the workbook has no sheet named {0}',
    ([s]) => $localize`:@@backend.import.sheet:the workbook has no sheet named ${s}:sheet:`,
  ],
  [
    'the file has no rows to import',
    () => $localize`:@@backend.import.empty:the file has no rows to import`,
  ],
  [
    'the file could not be read: {0}',
    ([d]) => $localize`:@@backend.import.read:the file could not be read: ${d}:detail:`,
  ],
  [
    'the database could not be written: {0}',
    ([d]) => $localize`:@@backend.import.write:the database could not be written: ${d}:detail:`,
  ],
  ['no file picked to import', () => $localize`:@@backend.import.none:no file picked to import`],
  ['the export is too large', () => $localize`:@@backend.export.large:the export is too large`],
  [
    'cannot write the file: {0}',
    ([d]) => $localize`:@@backend.export.write:cannot write the file: ${d}:detail:`,
  ],

  // The assistant and the model.
  ['the question is empty', () => $localize`:@@backend.assistant.empty:the question is empty`],
  [
    'the question is too long',
    () => $localize`:@@backend.assistant.tooLong:the question is too long`,
  ],
  ['invalid API key', () => $localize`:@@backend.llm.invalidKey:invalid API key`],
  [
    'a model API has nothing to download',
    () => $localize`:@@backend.llm.nothingToDownload:a model API has nothing to download`,
  ],
  [
    'the database has no tables to ask about',
    () => $localize`:@@backend.assistant.noTables:the database has no tables to ask about`,
  ],
  [
    'the model server at {url} is not reachable: {reason}',
    ([u, r]) =>
      $localize`:@@backend.llm.unreachable:the model server at ${u}:url: is not reachable: ${r}:detail:`,
  ],
  [
    'the model {0} is not available on the model server',
    ([m]) =>
      $localize`:@@backend.llm.missing:the model ${m}:model: is not available on the model server`,
  ],
  [
    'the API key was refused: {0}',
    ([d]) => $localize`:@@backend.llm.keyRefused:the API key was refused: ${d}:detail:`,
  ],
  [
    'no API key is set for the model API',
    () => $localize`:@@backend.llm.noKey:no API key is set for the model API`,
  ],
  [
    'the prompt is too long for the context window: about {estimated} tokens, limit {limit}',
    ([e, l]) =>
      $localize`:@@backend.llm.context:the prompt is too long for the context window: about ${e}:estimated: tokens, limit ${l}:limit:`,
  ],
  [
    'the model stopped before finishing its reply (output limit reached)',
    () =>
      $localize`:@@backend.llm.outputLimit:the model stopped before finishing its reply (output limit reached)`,
  ],
  [
    'the model server answered with an error: {0}',
    ([d]) => $localize`:@@backend.llm.server:the model server answered with an error: ${d}:detail:`,
  ],
  [
    'unexpected reply from the model server: {0}',
    ([d]) =>
      $localize`:@@backend.llm.unexpected:unexpected reply from the model server: ${d}:detail:`,
  ],

  // Settings, keychain and the app itself.
  [
    '{path} is not valid TOML: {reason}',
    ([p, r]) => $localize`:@@backend.config.toml:${p}:path: is not valid TOML: ${r}:detail:`,
  ],
  [
    'cannot write {path}: {reason}',
    ([p, r]) => $localize`:@@backend.config.write:cannot write ${p}:path:: ${r}:detail:`,
  ],
  [
    'model name cannot be empty',
    () => $localize`:@@backend.config.model:model name cannot be empty`,
  ],
  [
    'expected an http:// URL with a host',
    () => $localize`:@@backend.config.url:expected an http:// URL with a host`,
  ],
  [
    'expected an https:// URL, or http:// on localhost',
    () => $localize`:@@backend.config.apiUrl:expected an https:// URL, or http:// on localhost`,
  ],
  [
    'expected a number between 2048 and 131072',
    () => $localize`:@@backend.config.context:expected a number between 2048 and 131072`,
  ],
  [
    'expected a number between 0 and 5',
    () => $localize`:@@backend.config.repairs:expected a number between 0 and 5`,
  ],
  [
    'expected a positive number',
    () => $localize`:@@backend.config.positive:expected a positive number`,
  ],
  [
    'cannot determine the home folder of the current user',
    () => $localize`:@@backend.paths.home:cannot determine the home folder of the current user`,
  ],
  [
    'the system keychain is not available: {0}',
    ([d]) =>
      $localize`:@@backend.keychain.missing:the system keychain is not available: ${d}:detail:`,
  ],
  [
    'the system keychain refused the operation: {0}',
    ([d]) =>
      $localize`:@@backend.keychain.refused:the system keychain refused the operation: ${d}:detail:`,
  ],
  [
    'the app database failed: {0}',
    ([d]) => $localize`:@@backend.store.failed:the app database failed: ${d}:detail:`,
  ],
  [
    'no system randomness: {0}',
    ([d]) => $localize`:@@backend.random:no system randomness: ${d}:detail:`,
  ],
  ['updates are turned off', () => $localize`:@@backend.update.off:updates are turned off`],
  ['update: {0}', ([d]) => $localize`:@@backend.update.failed:update: ${d}:detail:`],
];

function pattern(template: string): RegExp {
  const literal = template
    .split(/\{[^}]*\}/)
    .map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  return new RegExp(`^${literal.join('(.+?)')}$`, 's');
}

const COMPILED = TEMPLATES.map(([template, render]) => [pattern(template), render] as const);

/** The message in the interface language, or `null` when no template matches it. */
export function knownBackendText(message: string): string | null {
  for (const [re, render] of COMPILED) {
    const match = re.exec(message);
    if (match) {
      return render(match.slice(1), backendText);
    }
  }
  return null;
}

/** The message in the interface language; text from a database server stays as it came. */
export function backendText(message: string): string {
  return knownBackendText(message) ?? message;
}

/** The English templates, for the test that every one of them is a real message. */
export const BACKEND_TEMPLATES = TEMPLATES.map(([template]) => template);

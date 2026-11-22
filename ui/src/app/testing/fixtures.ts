import { Commands } from '../core/ipc/commands';
import {
  AppInfo,
  ColumnRole,
  ConfigSnapshot,
  ConnectionProfile,
  ServerInfo,
  OpenedDatabase,
  QueryFootprint,
  QueryResult,
  Schema,
} from '../core/ipc/types';
import { LayoutEngine } from '../features/schema-diagram/layout-engine';
import { LayoutResult } from '../features/schema-diagram/layout.model';

export const info: AppInfo = {
  version: '1.2.3',
  paths: { config_file: '/cfg/config.toml', data_dir: '/data', log_dir: '/data/logs' },
};

export function snapshot(overrides: Partial<ConfigSnapshot> = {}): ConfigSnapshot {
  return {
    config: {
      version: 1,
      general: { language: 'system', theme: 'dark' },
      llm: {
        provider: 'anthropic',
        model: 'claude-opus-5-5',
        effort: 'medium',
        describe_model: 'claude-haiku-5-5',
        ollama_url: 'http://127.0.0.1:11434',
        ollama_model: '',
      },
      limits: {
        max_rows: 1000,
        statement_timeout_ms: 15000,
        max_agent_steps: 8,
        explain_cost_threshold: { postgres: 100000, mysql: 100000 },
      },
      privacy: { sample_rows_to_model: 'ask', max_result_rows_to_model: 50 },
      logging: { level: 'info' },
    },
    warnings: [],
    ...overrides,
  };
}

function column(name: string) {
  return { name, data_type: 'INTEGER', nullable: false };
}

export const shop: Schema = {
  dialect: 'sqlite',
  tables: [
    {
      id: 'customers',
      namespace: null,
      name: 'customers',
      kind: 'table',
      columns: [column('id'), column('name')],
      primary_key: ['id'],
      indexes: [],
      estimated_rows: null,
    },
    {
      id: 'orders',
      namespace: null,
      name: 'orders',
      kind: 'table',
      columns: [column('id'), column('customer_id')],
      primary_key: ['id'],
      indexes: [],
      estimated_rows: null,
    },
    {
      id: 'products',
      namespace: null,
      name: 'products',
      kind: 'table',
      columns: [column('id')],
      primary_key: ['id'],
      indexes: [],
      estimated_rows: null,
    },
  ],
  relations: [
    {
      from_table: 'orders',
      from_columns: ['customer_id'],
      to_table: 'customers',
      to_columns: ['id'],
      source: 'declared',
      confidence: null,
    },
    {
      from_table: 'orders',
      from_columns: ['id'],
      to_table: 'products',
      to_columns: ['id'],
      source: 'inferred',
      confidence: 80,
    },
  ],
};

export const opened: OpenedDatabase = {
  name: 'shop.sqlite',
  source: '/data/shop.sqlite',
  kind: 'sqlite',
  schema: shop,
  positions: [],
  server: null,
  warnings: [],
};

export const connection: ConnectionProfile = {
  id: 'c1',
  name: 'Shop on Postgres',
  engine: 'postgres',
  host: 'localhost',
  port: 54320,
  database: 'shop',
  username: 'dblit_ro',
  tls: { mode: 'auto', ca_file: null, client_cert_file: null, client_key_file: null },
};

export const serverInfo: ServerInfo = {
  version: '17.2',
  encrypted: false,
  verified: false,
  write_access: { can_write: false, reasons: [] },
};

export function footprint(
  tableIds: string[],
  options: {
    complete?: boolean;
    columns?: [string, string, ColumnRole][];
    joins?: { left: string; right: string; relation: number | null }[];
  } = {},
): QueryFootprint {
  const span = { start: 0, end: 1 };
  return {
    tables: tableIds.map((id, i) => ({
      table_id: id,
      name: id,
      alias: null,
      kind: 'table',
      span: { start: i * 10, end: i * 10 + id.length },
    })),
    columns: (options.columns ?? []).map(([table_id, column, role]) => ({
      table_id,
      column,
      role,
      span,
    })),
    joins: (options.joins ?? []).map((j) => ({
      left: { table_id: j.left, column: 'id' },
      right: { table_id: j.right, column: 'id' },
      kind: 'inner',
      relation: j.relation,
      span,
    })),
    diagnostics: [],
    complete: options.complete ?? true,
  };
}

export const result: QueryResult = {
  columns: [
    { name: 'id', kind: 'integer' },
    { name: 'name', kind: 'text' },
  ],
  rows: [
    [1, 'Giulia'],
    [2, null],
  ],
  truncated: false,
  elapsed_ms: 3,
};

/** Every command answers with sensible data unless a test overrides it. */
export function fakeCommands(overrides: Partial<Commands> = {}): Commands {
  return {
    appInfo: async () => info,
    getConfig: async () => snapshot(),
    currentDatabase: async () => null,
    openDatabase: async () => opened,
    openRecent: async () => opened,
    recentSources: async () => [],
    closeDatabase: async () => null,
    analyzeQuery: async () => footprint([]),
    formatQuery: async (sql) => sql.toUpperCase(),
    runQuery: async () => result,
    cancelQuery: async () => undefined,
    queryHistory: async () => [],
    saveTablePosition: async () => null,
    resetLayout: async () => null,
    decideRelation: async () => shop,
    listConnections: async () => [connection],
    saveConnection: async (profile) =>
      ({ ...connection, ...profile, id: profile.id || 'new-id' }) as ConnectionProfile,
    deleteConnection: async () => null,
    testConnection: async () => serverInfo,
    openConnection: async () => ({
      ...opened,
      name: connection.name,
      kind: 'postgres',
      server: serverInfo,
    }),
    pickCertificate: async () => null,
    ...overrides,
  };
}

/** Lays tables out in a row without ELK, which needs a real worker. */
export const fakeLayout: LayoutEngine = {
  async layout(request): Promise<LayoutResult> {
    const nodes: LayoutResult['nodes'] = {};
    let x = 0;
    for (const node of request.nodes) {
      nodes[node.id] = { x, y: 0 };
      x += node.width + 40;
    }
    const edges: LayoutResult['edges'] = {};
    for (const edge of request.edges) {
      edges[edge.id] = [nodes[edge.source], nodes[edge.target]];
    }
    return { nodes, edges, width: x, height: 200 };
  },
};

/** Lets pending promises and timers settle; the fakes resolve immediately. */
export function settle(ms = 0): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

import { Commands } from '../core/ipc/commands';
import { AppInfo, ConfigSnapshot, OpenedDatabase, QueryFootprint, Schema } from '../core/ipc/types';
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

export const shop: Schema = {
  dialect: 'sqlite',
  tables: [
    {
      id: 'customers',
      namespace: null,
      name: 'customers',
      kind: 'table',
      columns: [
        { name: 'id', data_type: 'INTEGER', nullable: false },
        { name: 'name', data_type: 'TEXT', nullable: false },
      ],
      primary_key: ['id'],
      indexes: [],
      estimated_rows: null,
    },
    {
      id: 'orders',
      namespace: null,
      name: 'orders',
      kind: 'table',
      columns: [
        { name: 'id', data_type: 'INTEGER', nullable: false },
        { name: 'customer_id', data_type: 'INTEGER', nullable: false },
      ],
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
    },
  ],
};

export const opened: OpenedDatabase = {
  name: 'shop.sqlite',
  path: '/data/shop.sqlite',
  kind: 'sqlite',
  schema: shop,
};

export function footprint(tableIds: string[], complete = true): QueryFootprint {
  return {
    tables: tableIds.map((id, i) => ({
      table_id: id,
      name: id,
      kind: 'table',
      span: { start: i * 10, end: i * 10 + id.length },
    })),
    diagnostics: [],
    complete,
  };
}

/** Every command answers with sensible data unless a test overrides it. */
export function fakeCommands(overrides: Partial<Commands> = {}): Commands {
  return {
    appInfo: async () => info,
    getConfig: async () => snapshot(),
    openDatabase: async () => opened,
    closeDatabase: async () => null,
    analyzeQuery: async () => footprint([]),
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

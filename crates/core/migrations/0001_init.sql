-- Everything here is local app state. No secrets: those live in the system keychain.
-- Times are milliseconds since the Unix epoch.

-- `source` identifies a database: the canonical file path for files, a connection id later.
CREATE TABLE recent_sources (
    source TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    opened_at INTEGER NOT NULL
);

CREATE TABLE diagram_positions (
    source TEXT NOT NULL,
    table_id TEXT NOT NULL,
    x REAL NOT NULL,
    y REAL NOT NULL,
    PRIMARY KEY (source, table_id)
);

-- What the user decided about an inferred relation. `relation` is a stable key built from the
-- tables and columns, so a decision survives reopening the database.
CREATE TABLE relation_decisions (
    source TEXT NOT NULL,
    relation TEXT NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('confirmed', 'rejected')),
    decided_at INTEGER NOT NULL,
    PRIMARY KEY (source, relation)
);

CREATE TABLE query_history (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    sql TEXT NOT NULL,
    ran_at INTEGER NOT NULL,
    elapsed_ms INTEGER,
    row_count INTEGER,
    error TEXT
);
CREATE INDEX query_history_by_source ON query_history (source, ran_at DESC);

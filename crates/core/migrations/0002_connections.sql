-- Connection profiles. Passwords are not here: they are in the system keychain under
-- "connection:<id>".
CREATE TABLE connections (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    engine TEXT NOT NULL CHECK (engine IN ('postgres', 'mysql')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    database TEXT NOT NULL,
    username TEXT NOT NULL,
    tls_mode TEXT NOT NULL CHECK (tls_mode IN ('auto', 'verify', 'no_verify', 'disabled')),
    ca_file TEXT,
    client_cert_file TEXT,
    client_key_file TEXT,
    created_at INTEGER NOT NULL
);

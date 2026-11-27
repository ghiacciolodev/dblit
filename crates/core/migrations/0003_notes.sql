-- What the user wrote about tables and columns, such as "4 = cancelled" for a status code. The
-- assistant reads these notes; the database itself cannot say what its codes mean.
-- column_name is '' for a note on the whole table, so the key stays a plain primary key.
CREATE TABLE notes (
    source TEXT NOT NULL,
    table_id TEXT NOT NULL,
    column_name TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (source, table_id, column_name)
);

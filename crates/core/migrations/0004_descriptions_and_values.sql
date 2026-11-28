-- Descriptions a model wrote about tables and columns, in the background. They are not notes:
-- the user's notes always win, and these are dropped first when the prompt must shrink.
-- fingerprint is the table's name, columns and types when it was described: a table whose
-- fingerprint changed is described again, the others keep their text.
CREATE TABLE descriptions (
    source TEXT NOT NULL,
    table_id TEXT NOT NULL,
    column_name TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    model TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (source, table_id, column_name)
);

-- The distinct values of short columns, read from the data once instead of at every opening.
-- They stay on this computer, in this file; fingerprint is the schema they were read for, and
-- old ones are read again.
CREATE TABLE column_values (
    source TEXT NOT NULL PRIMARY KEY,
    fingerprint TEXT NOT NULL,
    facts TEXT NOT NULL,
    gathered_at INTEGER NOT NULL
);

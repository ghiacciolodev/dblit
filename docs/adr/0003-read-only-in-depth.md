# 3. Read only, enforced at several independent layers

- Status: accepted
- Date: 2026-11-22

## Context

Both the user and the agent write SQL. A single write slipping through could destroy data that is
not ours.

## Decision

Every query passes through:

1. a syntactic guard on the parsed tree, which accepts only read statements;
2. a read-only session or transaction on the database;
3. server-side and client-side timeouts;
4. a warning when the database user has write privileges.

The guard returns a type that can only be built by passing the check, and the executor accepts
only that type.

## Alternatives

- **Only the syntactic check.** Parsers and servers can read the same text differently (MySQL
  executable comments are one example).
- **Only database permissions.** Users often connect with accounts that can write.

## Consequences

- Some valid read queries will be rejected when the parser does not understand them. A false
  rejection is acceptable; a false acceptance is not.

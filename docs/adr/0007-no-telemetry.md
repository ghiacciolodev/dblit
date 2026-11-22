# 7. No telemetry

- Status: accepted
- Date: 2026-11-22

## Context

dblit sees database structures and data. Usage statistics would help prioritise work, but any
data leaving the machine is a privacy cost.

## Decision

dblit sends nothing anywhere except to the language model API the user chooses.

## Alternatives

- **Opt-in telemetry.** Needs a backend, a privacy policy and careful filtering, for a personal
  project with few users.

## Consequences

- Bugs are reported by users, with the logs they choose to attach ("open log folder").

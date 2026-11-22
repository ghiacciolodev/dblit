# 4. Own HTTP client for the Claude API

- Status: accepted
- Date: 2026-11-22

## Context

There is no official Anthropic SDK for Rust. The agent needs streaming, tool use, refusal
handling, retries and prompt caching.

## Decision

Write a typed client on top of `reqwest`, limited to the endpoints dblit uses, tested against
recorded responses and a fake HTTP server.

## Alternatives

- **Community crates.** Coverage and maintenance vary, and API changes would reach us on someone
  else's schedule.

## Consequences

- More code to own, but every request and error path is tested and under our control.
- API changes must be tracked by hand.

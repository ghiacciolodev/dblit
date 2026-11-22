# 5. Own SVG diagram with ELK layout

- Status: accepted
- Date: 2026-11-22

## Context

The schema diagram is the core of the product: it must highlight tables, columns and joins as the
user types, and stay smooth with hundreds of tables.

## Decision

Render the diagram with an Angular component in SVG. Compute the layout with elkjs (layered
algorithm) in a Web Worker. Draw only what is in the viewport and reduce detail when zoomed out.

## Alternatives

- **Generic graph libraries.** Most target React, and highlighting and performance would depend
  on their internals.

## Consequences

- Full control over highlighting and rendering cost.
- WebKitGTK is slower with many SVG nodes; if benchmarks fail there, the zoomed-out level moves to
  canvas.

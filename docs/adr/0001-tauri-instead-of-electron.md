# 1. Tauri instead of Electron

- Status: accepted
- Date: 2026-11-22

## Context

dblit is a desktop app for three operating systems that handles database credentials. The shell
decides installer size, memory use and how much the interface layer can reach.

## Decision

Use Tauri 2. The interface runs in the system webview; the backend is a Rust binary.

## Alternatives

- **Electron.** Installers around 150 MB and a Node.js main process with full system access,
  which is exactly where credentials would live.

## Consequences

- Small installers and memory use; one Rust codebase for the backend.
- Tauri capabilities restrict which commands the webview can call (see ADR 0002).
- Three different webviews (WebView2, WKWebView, WebKitGTK) must be tested; rendering and
  performance can differ between them.

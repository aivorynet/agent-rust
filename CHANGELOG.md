# Changelog

All notable changes to the AIVory Monitor Rust Agent will be documented in this file.

This project adheres to [Semantic Versioning](https://semver.org/).

## [1.1.0] - 2026-12-23

### Added
- `flush(timeout)` and `FLUSH_TIMEOUT` (3 s)
- Secrets (by name and by text pattern) are replaced with `[hidden]` before the send

### Changed
- No limit on reconnect attempts; exponential backoff up to 60 s. Only a rejected key or `shutdown()` stops it
- Default capture depth is 3

### Fixed
- `init()` dropped its runtime at once, and no event was ever sent
- Events captured without a connection now wait in a queue (max 100) and are sent after `registered`
- A panic is sent before the process ends; the previous panic hook is called
- The top stack frame is the caller, not the agent

## [1.0.1] - 2026-02-27

### Changed
- Updated WebSocket endpoint to `wss://api.aivory.net/monitor/agent`

## [1.0.0] - 2026-02-16

### Added
- Automatic panic hook installation for panic capture
- Backtrace capture with full stack frame information
- Manual error capture via `aivory_monitor::capture_error()`
- Error capture with additional context
- User and custom context enrichment
- Async WebSocket transport via tokio and tokio-tungstenite
- Configurable sampling rate and capture depth
- Environment variable and programmatic configuration
- Thread-safe global agent with once_cell and parking_lot
- Graceful shutdown support

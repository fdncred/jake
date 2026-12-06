# Nushell runs in process, on one engine thread

jake links the Nushell crates and keeps one `EngineState` and `Stack` on a
dedicated thread, instead of driving a `nu` subprocess. Only in process does
jake get values rather than text, which is what makes real tables, Copy As,
Export and nested-value drill-down possible. The UI never waits on that
thread: it reads a cloned snapshot of the session for completions,
highlighting and copy conversions.

## Consequences

- jake is built against one Nushell revision: Nushell's `main`, pinned by
  `Cargo.lock` and moved forward with `cargo update`. A `config.nu` written for
  a `nu` newer or older than that revision can report errors at startup.
- A command that never checks for interrupts cannot be stopped. Restart starts
  a new session, but cannot end the old thread.
- `input`, `explore` and other commands that read the process's own terminal
  do not work: jake's stdin is `/dev/null` (see ADR 0002). jake replaces
  `input`, `input list` and `explore` with its own (see ADR 0007).

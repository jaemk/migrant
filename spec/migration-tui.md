# Migration TUI

tui subcommand with interactive migration list and apply controls.

## TUI-1

`migrant tui` launches a terminal UI listing all managed migrations, and applied ones that are
missing, with the marks and annotations of `status` (CLIMIG-6).

## TUI-2

Navigation: `j`/`k` or Up/Down arrows move the selection, and `g`/`G` or Home/End select the first
and last. It starts at the next migration to apply, or at the last one when none is pending. Without
migrations the message names `migrant new`.

## TUI-3

Apply controls: `u` applies the next up migration, `d` applies the next down migration,
`a` applies all up, `D` applies all down. `t` runs to the selected migration (MIGRATOR-11): up
through it when it is not applied, down to it when it is. All but `u` first show the number
of migrations and the last one, from `Migrator::plan`, and run only if the next key is `y`. If the
run would then be of other migrations, e.g. since another process applied one, it is not made. Keys
pressed during a run are dropped, except the ones of TUI-4 that exit.

## TUI-4

`r` refreshes migration status; `q`, Esc, or Ctrl+C exits. Pressed during a run, it exits when the
run ends, or not at all if that failed, to show the error.

## TUI-5

A detail pane, beside the list in a terminal at least 110 columns wide and below it otherwise,
shows the selected migration: how long ago it was applied, both checksums when it has drifted, and
the contents of its `up.sql` and `down.sql`, wrapped to its width. PgUp and PgDn scroll it.

## TUI-6

A run waits at most 5 seconds for a lock (MIGRATOR `lock_timeout`), then shows the error. The footer
grows to fit the message, up to 8 rows.

Coverage: unit tests in `src/tui.rs` against an in-memory sqlite config (TUI-1 rendered
list and applied marks via ratatui's `TestBackend`, TUI-2 navigation and selection
clamping, TUI-3 all apply keys, confirmation, and already-complete messages, TUI-4 refresh and
all quit keys, TUI-5 and TUI-6 against a settings file in a temporary directory), and `tests/migrant.rs::tui_requires_an_interactive_terminal` for the non-tty
guard.

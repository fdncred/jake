# No terminal underneath; each Screen-bound program gets its own

jake has no terminal. Nushell's values are drawn directly, and an external
program gets a pseudo-terminal (ConPTY on Windows) only when its output would
reach the screen.
That program's screen is emulated and painted as a Terminal Block inside its
Entry. When the program exits, the block freezes into selectable text. This is
how `vim`, `htop`, `less`, progress bars and colored `ls` work without
refusing them and without turning the whole window into a terminal emulator.

## Considered options

- **A terminal emulator as the viewport**, with Nushell inside it. That is
  just a terminal again, still bound by rows and columns, and output would be
  text, not values.
- **Refusing full-screen programs.** That is simpler, but breaks everyday
  tools.

## Consequences

- "Screen-bound" means both stdout and stderr go to the screen.
  `^cmd | lines`, `let x = (^cmd)`, `^cmd o> file` and `^cmd e>| ...` run as
  `nu` runs them, with no terminal.
- While a program runs, its block has keyboard focus, as in a terminal:
  ctrl-c, Tab and the arrows go to the program, and Stop sends ctrl-c, then
  kills the program and everything it started after a second: its process
  group on Unix, its job object on Windows.
- `PAGER` and `GIT_PAGER` default to `cat`, so output stays in the Transcript
  as text instead of opening a pager.
- jake's own stdin reads from the null device (`/dev/null`, `NUL`), so a
  launch from a shell never hangs waiting on that shell's terminal. Programs in a Terminal Block read
  their own pseudo-terminal, but Nushell commands that read the process's
  terminal, such as `input` and `explore`, get nothing. jake replaces
  `input`, `input list` and `explore` with its own (see ADR 0007).

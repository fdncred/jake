# Programs in a terminal

jake has no terminal underneath it. When an external program's output would
reach the screen, jake gives that one program a pseudo-terminal of its own
and paints its screen inside the Entry as a Terminal Block. `vim`, `htop`,
`less`, colored `ls` and progress bars all work this way.

![vim editing a file inside the Transcript](images/terminal.png)

A program counts as Screen-bound when both its stdout and its stderr would
reach the screen. Anything else runs exactly as in `nu`, with no terminal:
`^cmd | lines`, `let x = (^cmd)`, `^cmd o> file` and `^cmd e>| ...` all
capture the output as usual. See
[ADR 0002](adr/0002-a-terminal-per-screen-bound-program.md).

## While it runs

The Terminal Block has the keyboard while its program runs. Keys go to the
program the way a terminal sends them, ctrl-c, ctrl-l and Tab included.
cmd-v pastes into the program, and every other cmd shortcut stays jake's.

On Windows and Linux every ctrl shortcut goes to the program, as `vim` and
`emacs` expect. ctrl-shift-v pastes there, and the ctrl-shift shortcuts stay
jake's.

**Stop** in the toolbar sends ctrl-c. If the program is still running a
second later, jake kills it and everything it started: its process group on
macOS and Linux, its job object on Windows.

The terminal is as big as the Transcript has room for. That size is the
Grid, and `term size` reports it.

## When it exits

The Block freezes into the program's final screen, as text you can select
and copy like any other. A program that exits with a non-zero code sets
the Entry's exit code, as in `nu`.

## Pagers

`PAGER` and `GIT_PAGER` default to `cat`, so `git log` prints into the
Transcript, where the text stays to scroll and copy, instead of opening a
pager. Windows has no `cat`, so there only `GIT_PAGER` is set. Set either one
in `env.nu` to use your own pager.

## Limits

- Terminal Blocks don't report the mouse to programs, so the wheel in `vim`
  or `less` scrolls the Transcript instead.
- `input listen` and `input --bytes-until-any` read the process's own
  terminal, which jake doesn't have. jake's stdin is the null device.
- On Windows a program that starts a synchronized update and never ends it
  is drawn only when more output arrives, not after a timeout.

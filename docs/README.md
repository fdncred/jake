# jake documentation

These pages describe what jake does with your pipelines and what you can do
with its window. They don't teach Nushell. Where jake behaves as `nu` does,
they say so and move on.

The capitalized words, such as Entry, Block, Stage and Session, have exact
meanings, defined in [GLOSSARY.md](../GLOSSARY.md).

## Using jake

- [The window](the-window.md): the Transcript, Entries and Blocks, the Prompt
  Editor and the status bar.
- [Tables](tables.md): Drawn and Text views, `table` flags, column profiles,
  data bars and right-click refinements.
- [Charts](charts.md): `chart` and the Chart button.
- [Markdown](markdown.md): text drawn formatted, with its source a click away.
- [Programs in a terminal](terminals.md): `vim`, `htop`, `less` and progress
  bars inside the Transcript.
- [Stages](stages.md): what each command of a pipeline passed on.
- [The Pipeline Designer](designer.md): a pipeline as boxes on a canvas, to
  build, reorder and run with the data moving between them, and a script's
  pipelines to step through.
- [Effects](effects.md): what a pipeline would write, delete or send,
  without doing it.
- [Live Entries](live-entries.md): a pipeline that reruns on a timer or when
  files change.
- [Comparisons](comparisons.md): what differs between two results.
- [Questions and the Explorer](questions-and-explorer.md): `input`,
  `input list` and `explore`.
- [Notebooks](notebooks.md): rerunning and editing Entries in place, and
  saving the Transcript.
- [The Scope Panel](scope-panel.md): the Session's variables, modules and
  environment.
- [The Sources Panel](sources-panel.md): data files, SQLite tables, `stor`
  and dataframes, and the code that opens them.
- [Help while typing](help-while-typing.md): Signature Help, Column Completion,
  parse errors and Command Search.
- [Copying and saving](copying-and-saving.md): the clipboard, Copy As,
  exports and Pictures.
- [Agents](agents.md): a coding agent running Nushell in jake, with what
  changes things waiting for you.
- [Settings and keys](settings-and-keys.md).

## Inside jake

- [How jake runs Nushell](how-jake-runs-nushell.md): the Session thread, how
  values become Blocks, terminals, and which features run on a copy of the
  Session.
- [Development](development.md): building, tracking Nushell's main branch,
  logs and the snapshot mode the images here were made with.

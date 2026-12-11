# The Loaded Files Panel

The Loaded Files Panel lists every file Nushell has loaded into the Session,
the same ones `view files` lists, and shows the source of the one you click.
Open it with the file button in the toolbar, **View > Show or Hide Loaded
Files Panel**, or cmd-shift-f.

![The Loaded Files Panel with orders.nu picked, and its source in the Code pane below](images/loaded-files.png)

It has four sections:

- **Files**: the config files, scripts and modules read from disk, with the
  folder each is in.
- **Entries**: the source of each pipeline you ran, by its first line.
  `view files` calls every one of them `entry`.
- **Nushell**: what Nushell makes itself as it starts, such as its default
  config and the environment it was started with.
- **Standard library**: the `std` and `std-rfc` modules.

The filter field at the top lists only files whose name or folder contains
what you type. A click on a section heading folds the section.

Click a file and its source opens in the Code pane, highlighted as the Prompt
Editor highlights Nushell. It is there to read: you can select and copy from
it, but not change it. Restarting Nushell keeps the file open if the new
Session loads it too.

The source is what Nushell parsed, which may not be what is on disk now. When
a module changes and you `use` it again, Nushell keeps both versions, and the
panel numbers them in the order Nushell read them: **version 1 of 2** and
**version 2 of 2**. Nushell doesn't say which one is in use. Change the file
back and `use` it again, and it uses version 1 again.

The panel follows the Session, so an Entry's source and whatever it loaded
are there once it finishes.

## Arranging the panels

The [Scope Panel](scope-panel.md), the [Sources Panel](sources-panel.md), the
Loaded Files Panel and the Code pane are panes beside the Transcript. Drag a
pane's tab to put it above, below, beside or among the others, and drag the
border of the whole side to make it wider or narrower. The menu at the right
of a pane's tabs hides it, zooms it to fill the side, or puts the layout back
with **Reset Layout**. They work as the Pipeline Designer's panes do, under
[Arranging the panes](designer.md#arranging-the-panes).

A panel's toolbar button and shortcut hide it when it is in front, and bring
it to the front otherwise. jake opens with the panels you left open, where you
left them. The Transcript always shows.

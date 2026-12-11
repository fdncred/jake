# The Scope Panel

The Scope Panel lists what the Session holds, beside the Transcript. Open it
with the panel button in the toolbar, **View > Show or Hide Scope Panel**,
or cmd-shift-e. You can
[move it and make it wider](loaded-files-panel.md#arranging-the-panels).

![The Scope Panel beside the Transcript, with GREETING marked as new](images/scope-panel.png)

It has four sections: variables, modules, active overlays and `$env`. Each
row gives the name, the type or a module's description, and the value on one
line.

A colored bar marks what the last Entry added or changed, such as a new
`let`, or the `PWD` and `OLDPWD` a `cd` moved. `CMD_DURATION_MS`, which every
Entry sets, is never marked. Each section heading counts its rows and what
changed, and a click on it folds the section.

The filter field at the top lists only names containing what you type.

Click a row to insert it into the prompt, or into the Entry you are editing:
`$x` for a variable, `$env.NAME` for an environment variable, or the name of
a module or overlay.

The panel follows the Session, so [Reruns](notebooks.md) change it too.
[Live Entries](live-entries.md) and [Probes](stages.md) run on copies of the
Session and never show up here.

# Charts

End a pipeline with `chart` to draw its rows as a chart instead of a table.

![A bar chart of the largest files in src](images/chart.png)

```nu
ls | chart
ls | chart bar --x name --y size
ls | chart bar --x size --y name
history | chart line
```

`chart` is jake's own command. The kinds are `bar`, `line`, `histogram` and
`scatter`. Leave the kind and columns out and jake picks them from the data.
A column of dates makes a line, a column of names makes bars, and two columns
of numbers make a scatter.

`--x` names the column along the bottom and `--y` the column up the side,
and the menus name them the same way. Bars stand up from the bottom when
their values are on `y` and lie on their side when their values are on `x`:
`ls | chart bar --x size --y name` draws each file's size as a bar running
out from its name. A bar chart lies down, too, when `y` holds dates.

The menus along the chart's top change the kind and the columns, and
**Switch axes** beside them trades the columns on `x` and `y`: standing bars
lie down, lying bars stand up, and a scatter turns over. **Table**, under the
chart, shows the rows as a table again, and every table Block has a
**Chart** button that goes the other way.

A chart of a stream grows as rows arrive. A bar chart draws its first 200
rows, and a histogram counts every row. Sizes, durations and dates on the
axes read as they do in the table.

Labels never run into each other. When neither axis is named and there are
too many names to label bars standing side by side, the bars lie on their
side, one under another, each with its name beside it, and the chart grows
taller to fit them; the menus then read `x` for the values and `y` for the
names. Lying down, a bar chart draws its first 100 rows, and a name longer
than 40 characters loses its middle; hover a bar to read it whole. Along the
bottom of other charts, such as dates, numbers, histograms and bars whose
names you put on `x`, jake writes as many labels as fit, evenly spread from
the first to the last.

The chart stays when you edit its Entry or run it again, with the kind,
columns and axes picked above it. An Entry whose `chart` you switched to
**Table** stays a table, until you change what its `chart` asks for.

Anywhere but the end of a pipeline, `chart` passes its input on unchanged.

To save a chart as an image, use **File > Save Result as PNG**, or give
**File > Export Result As** a `.png` name, which it suggests for a chart. See
[Copying and saving](copying-and-saving.md#pictures).

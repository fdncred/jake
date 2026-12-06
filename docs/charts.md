# Charts

End a pipeline with `chart` to draw its rows as a chart instead of a table.

![A bar chart of the largest files in src](images/chart.png)

```nu
ls | chart
ls | chart bar --x name --y size
history | chart line
```

`chart` is jake's own command. The kinds are `bar`, `line`, `histogram` and
`scatter`. Leave the kind and columns out and jake picks them from the data.
A column of dates makes a line, a column of names makes bars, and two columns
of numbers make a scatter.

The menus along the chart's top change the kind and the columns. **Table**,
under the chart, shows the rows as a table again, and every table Block has a
**Chart** button that goes the other way.

A chart of a stream grows as rows arrive. A bar chart draws its first 200
rows, and a histogram counts every row. Sizes, durations and dates on the
axes read as they do in the table.

Anywhere but the end of a pipeline, `chart` passes its input on unchanged.

To save a chart as an image, use **File > Save Result as PNG**, or give
**File > Export Result As** a `.png` name, which it suggests for a chart. See
[Copying and saving](copying-and-saving.md#pictures).

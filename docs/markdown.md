# Markdown

Text whose pipeline metadata names a Markdown content type is drawn
formatted, as a Markdown viewer shows it. That covers headings, emphasis,
links, inline code, lists and task lists, quotes, code blocks and tables.

<img src="images/markdown.png" width="864" alt="A deploy checklist drawn as formatted Markdown">

These pipelines make Markdown text:

```nu
open --raw README.md                                 # a .md file, read as text
ls | to md                                           # any value, converted
$text | metadata set --content-type text/markdown    # any string, marked
```

Plain `open README.md` doesn't qualify, since Nushell parses the file into a
table of its parts. `text/x-markdown` counts as Markdown too.

**Source**, under the Block, shows the Markdown as written, as plain text in
the monospace font. **Preview** formats it again.

A document over about 4 KB is parsed in the background, so it can take a
moment to appear.

## Images

Images written into the Markdown as `data:` URLs are shown. Images from files
or the web are not, and jake fetches nothing from the network. Each image
that fails to load writes one error line to jake's log.

## Saving

A [Picture](copying-and-saving.md#pictures) draws a Markdown Block as it is
shown, formatted or as source. jake waits for a long document to be parsed
before drawing it, and cuts one too tall for a single Picture at the bottom
edge. `data:` images don't appear in Pictures.

[Notebooks](notebooks.md) and Markdown exports keep the Markdown as it is,
and an opened notebook draws it formatted again.

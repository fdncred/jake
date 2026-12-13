//! The String Builder's steps: what it can do with a column of text, a
//! list of strings or one string, the nushell each step writes, and what
//! its preview shows of a step run on the first few values.

use nu_protocol::{Config, Value};
use thiserror::Error;

use crate::refine::{Conversion, convert, member};

/// The most rows or items a preview runs a step on.
pub const SAMPLE_ROWS: usize = 5;
/// The most lines of one string a preview runs a step on.
pub const SAMPLE_LINES: usize = 20;
/// The most columns a preview shows.
const PREVIEW_COLUMNS: usize = 8;

/// What the String Builder works on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A column of a table whose every cell is a string, by name.
    Column(String),
    /// A list of strings.
    Values,
    /// One string, such as a program's output or a file read as text.
    Text,
}

/// A change of case, by the `str` command that makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Lower,
    Upper,
    Capitalize,
    Title,
    Snake,
    Kebab,
    Camel,
    Pascal,
}

impl Case {
    /// Every case, in the order the builder offers them.
    pub const ALL: [Self; 8] = [
        Self::Lower,
        Self::Upper,
        Self::Capitalize,
        Self::Title,
        Self::Snake,
        Self::Kebab,
        Self::Camel,
        Self::Pascal,
    ];

    /// Its chip, written in the case it makes.
    fn label(self) -> &'static str {
        match self {
            Self::Lower => "lowercase",
            Self::Upper => "UPPERCASE",
            Self::Capitalize => "Capitalize",
            Self::Title => "Title Case",
            Self::Snake => "snake_case",
            Self::Kebab => "kebab-case",
            Self::Camel => "camelCase",
            Self::Pascal => "PascalCase",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Self::Lower => "str downcase",
            Self::Upper => "str upcase",
            Self::Capitalize => "str capitalize",
            Self::Title => "str title-case",
            Self::Snake => "str snake-case",
            Self::Kebab => "str kebab-case",
            Self::Camel => "str camel-case",
            Self::Pascal => "str pascal-case",
        }
    }
}

/// How text is matched to keep its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Match {
    /// Holds the text anywhere.
    Contains,
    /// Begins with the text.
    StartsWith,
    /// Ends with the text.
    EndsWith,
    /// Matches a regular expression.
    Regex,
}

impl Match {
    /// Every way, in the order the builder offers them.
    pub const ALL: [Self; 4] = [
        Self::Contains,
        Self::StartsWith,
        Self::EndsWith,
        Self::Regex,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Contains => "Contains",
            Self::StartsWith => "Starts with",
            Self::EndsWith => "Ends with",
            Self::Regex => "Matches",
        }
    }

    /// The condition on `subject`, such as `name` or `$it`.
    fn condition(self, subject: &str, text: &str) -> String {
        match self {
            Self::Contains => format!("({subject} | str contains {text})"),
            Self::StartsWith => format!("{subject} starts-with {text}"),
            Self::EndsWith => format!("{subject} ends-with {text}"),
            Self::Regex => format!("{subject} =~ {text}"),
        }
    }
}

/// A text format one string can be read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Tsv,
    Json,
}

impl Format {
    /// Every format, in the order the builder offers them.
    pub const ALL: [Self; 3] = [Self::Csv, Self::Tsv, Self::Json];

    fn label(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
            Self::Json => "JSON",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Self::Csv => "from csv",
            Self::Tsv => "from tsv",
            Self::Json => "from json",
        }
    }
}

/// The builder's rows of steps, each holding steps of one purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Tidy,
    Edit,
    Keep,
    Split,
    ReadAs,
}

impl Group {
    /// Every row, top to bottom.
    pub const ALL: [Self; 5] = [
        Self::Tidy,
        Self::Edit,
        Self::Keep,
        Self::Split,
        Self::ReadAs,
    ];

    /// The row's label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Tidy => "Tidy",
            Self::Edit => "Edit",
            Self::Keep => "Filter",
            Self::Split => "Split",
            Self::ReadAs => "Read as",
        }
    }
}

/// A text box a step needs filled in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// Its label, such as `Find`.
    pub label: &'static str,
    /// What it shows while empty.
    pub placeholder: &'static str,
}

/// What a step needs filled in before it can be written.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum NotReady {
    /// A box it needs is empty.
    #[error("Type {0}")]
    Missing(&'static str),
    /// A box that takes a whole number holds something else.
    #[error("{0} must be a whole number")]
    NotNumber(&'static str),
    /// A pattern opens a column's name with `{` and doesn't close it.
    #[error("Close the {{ with a }}")]
    OpenBrace,
}

/// What a step's boxes and switches hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// The first box.
    pub first: String,
    /// The second box.
    pub second: String,
    /// The Regex switch: the text is a regular expression.
    pub regex: bool,
    /// The All switch: every match, not only the first.
    pub all: bool,
}

/// One thing the String Builder can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// `str trim`.
    Trim,
    /// A change of case.
    Case(Case),
    /// `str replace`.
    Replace,
    /// `str substring`: the characters from one place to another.
    Substring,
    /// `where`: the rows whose text matches.
    Keep(Match),
    /// `lines`.
    Lines,
    /// `split row`: a row for each piece.
    SplitRows,
    /// `split column`: a column for each piece.
    SplitColumns,
    /// `parse`: columns from a pattern's `{name}` placeholders, or a
    /// regular expression's named groups.
    Parse,
    /// `detect columns`: columns from text laid out in aligned columns.
    DetectColumns,
    /// `from csv` and the like.
    From(Format),
    /// `into int`, `detect type` and the like.
    Convert(Conversion),
}

impl Step {
    /// Every step, in the order the builder offers them.
    pub fn all() -> Vec<Self> {
        let mut steps = vec![Self::Trim];
        steps.extend(Case::ALL.map(Self::Case));
        steps.extend([Self::Replace, Self::Substring]);
        steps.extend(Match::ALL.map(Self::Keep));
        steps.extend([
            Self::Lines,
            Self::SplitRows,
            Self::SplitColumns,
            Self::Parse,
            Self::DetectColumns,
        ]);
        steps.extend(Format::ALL.map(Self::From));
        steps.extend(Conversion::ALL.map(Self::Convert));
        steps
    }

    /// The row it sits in.
    pub fn group(self) -> Group {
        match self {
            Self::Trim | Self::Case(_) => Group::Tidy,
            Self::Replace | Self::Substring => Group::Edit,
            Self::Keep(_) => Group::Keep,
            Self::Lines
            | Self::SplitRows
            | Self::SplitColumns
            | Self::Parse
            | Self::DetectColumns => Group::Split,
            Self::From(_) | Self::Convert(_) => Group::ReadAs,
        }
    }

    /// Its chip.
    pub fn label(self) -> &'static str {
        match self {
            Self::Trim => "Trim",
            Self::Case(case) => case.label(),
            Self::Replace => "Replace",
            Self::Substring => "Substring",
            Self::Keep(how) => how.label(),
            Self::Lines => "Lines",
            Self::SplitRows => "Into rows",
            Self::SplitColumns => "Into columns",
            Self::Parse => "Parse",
            Self::DetectColumns => "Detect columns",
            Self::From(format) => format.label(),
            Self::Convert(to) => to.label(),
        }
    }

    /// What the step does, for its chip's tooltip.
    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Trim => "Take the spaces off both ends",
            Self::Case(_) => "Change the letters' case",
            Self::Replace => "Replace the text found with other text",
            Self::Substring => "Keep the characters from one place to another, counting from 0",
            Self::Keep(Match::Regex) => "Keep the rows whose text matches a regular expression",
            Self::Keep(Match::Contains | Match::StartsWith | Match::EndsWith) => {
                "Keep the rows whose text matches"
            }
            Self::Lines => "Make a row of each line",
            Self::SplitRows => "Make a row of each piece between separators",
            Self::SplitColumns => "Make a column of each piece between separators",
            Self::Parse => "Make columns from a pattern such as {name} {size}",
            Self::DetectColumns => "Make columns from text laid out in aligned columns",
            Self::From(_) => "Read the text as this format",
            Self::Convert(_) => "Read each value as this type",
        }
    }

    /// Whether it can work on `target`. Every value it works on is a
    /// string already, so it is never offered to make them strings.
    pub fn offered(self, target: &Target) -> bool {
        match (self, target) {
            (Self::Convert(Conversion::String), _) => false,
            (Self::Trim | Self::Case(_) | Self::Replace | Self::Keep(_), _)
            | (Self::Substring | Self::Convert(_), Target::Column(_) | Target::Values)
            | (Self::SplitColumns | Self::Parse, _)
            | (Self::SplitRows | Self::DetectColumns, Target::Values | Target::Text)
            | (Self::Lines | Self::From(_), Target::Text) => true,
            (Self::Substring | Self::Convert(_), Target::Text)
            | (Self::SplitRows | Self::DetectColumns, Target::Column(_))
            | (Self::Lines | Self::From(_), Target::Column(_) | Target::Values) => false,
        }
    }

    /// The boxes it needs filled in.
    pub fn fields(self) -> Vec<Field> {
        let field = |label, placeholder| Field { label, placeholder };
        match self {
            Self::Replace => vec![field("Find", "text to find"), field("With", "nothing")],
            Self::Substring => vec![field("From", "0"), field("To", "the end")],
            Self::Keep(Match::Regex) => vec![field("Pattern", "regular expression")],
            Self::Keep(Match::Contains | Match::StartsWith | Match::EndsWith) => {
                vec![field("Text", "text to match")]
            }
            Self::SplitRows | Self::SplitColumns => vec![field("Separator", ",")],
            Self::Parse => vec![field("Pattern", "{name} {size}")],
            Self::Trim
            | Self::Case(_)
            | Self::Lines
            | Self::DetectColumns
            | Self::From(_)
            | Self::Convert(_) => Vec::new(),
        }
    }

    /// Whether it offers the Regex switch, and the All switch.
    pub fn switches(self) -> (bool, bool) {
        match self {
            Self::Replace => (true, true),
            Self::SplitRows | Self::SplitColumns | Self::Parse => (true, false),
            Self::Trim
            | Self::Case(_)
            | Self::Substring
            | Self::Keep(_)
            | Self::Lines
            | Self::DetectColumns
            | Self::From(_)
            | Self::Convert(_) => (false, false),
        }
    }

    /// Whether each value it makes stands for the value it was made from,
    /// so the preview shows them side by side.
    fn pairs(self, target: &Target) -> bool {
        let row_for_row = match self {
            Self::Trim | Self::Case(_) | Self::Replace | Self::Substring | Self::Convert(_) => true,
            Self::Keep(_)
            | Self::Lines
            | Self::SplitRows
            | Self::SplitColumns
            | Self::Parse
            | Self::DetectColumns
            | Self::From(_) => false,
        };
        row_for_row && *target != Target::Text
    }

    /// The nushell it writes.
    ///
    /// # Arguments
    ///
    /// * `args` - What its boxes and switches hold.
    /// * `target` - What it works on.
    ///
    /// # Returns
    ///
    /// The command to put on the end of a pipeline, such as
    /// `str replace --all "-" "_" name`.
    ///
    /// # Errors
    ///
    /// Returns [`NotReady`] when a box it needs is empty, or a number box
    /// holds something else.
    ///
    /// # Examples
    ///
    /// ```
    /// use jake::strings::{Args, Step, Target};
    ///
    /// let args = Args { first: ",".into(), ..Args::default() };
    /// let code = Step::SplitColumns.code(&args, &Target::Values)?;
    /// assert_eq!(code, r#"split column ",""#);
    /// # Ok::<(), jake::strings::NotReady>(())
    /// ```
    pub fn code(self, args: &Args, target: &Target) -> Result<String, NotReady> {
        let column = match target {
            Target::Column(name) => Some(name.as_str()),
            Target::Values | Target::Text => None,
        };
        // The cell path a `str` command takes, after a space.
        let path = column
            .map(|name| format!(" {}", member(name)))
            .unwrap_or_default();
        let regex = if args.regex { " --regex" } else { "" };
        let code = match self {
            Self::Trim => format!("str trim{path}"),
            Self::Case(case) => format!("{}{path}", case.command()),
            Self::Replace => {
                let find = required(&args.first, "the text to find")?;
                let all = if args.all { " --all" } else { "" };
                format!(
                    "str replace{all}{regex} {find} {}{path}",
                    quote(&args.second)
                )
            }
            Self::Substring => format!("str substring {}{path}", range(args)?),
            Self::Keep(how) => {
                let text = required(&args.first, "the text to match")?;
                let subject = match column {
                    Some(name) if member(name) == name => name.to_string(),
                    Some(name) => format!("$it.{}", member(name)),
                    None => "$it".to_string(),
                };
                let keep = format!("where {}", how.condition(&subject, &text));
                match target {
                    Target::Text => format!("lines | {keep}"),
                    Target::Column(_) | Target::Values => keep,
                }
            }
            Self::Lines => "lines".to_string(),
            Self::SplitRows => {
                format!("split row{regex} {}", required(&args.first, "a separator")?)
            }
            Self::SplitColumns => {
                let separator = required(&args.first, "a separator")?;
                pieces(target, &format!("split column{regex} {separator}"))
            }
            Self::Parse => {
                let pattern = required(&args.first, "a pattern")?;
                if !args.regex && leaves_brace_open(&args.first) {
                    return Err(NotReady::OpenBrace);
                }
                pieces(target, &format!("parse{regex} {pattern}"))
            }
            Self::DetectColumns => match target {
                Target::Values => "str join (char nl) | detect columns".to_string(),
                Target::Column(_) | Target::Text => "detect columns".to_string(),
            },
            Self::From(format) => format.command().to_string(),
            Self::Convert(to) => convert(column, to),
        };
        Ok(code)
    }
}

/// Whether a `parse` pattern opens a column's name with `{` and never
/// closes it, which nushell refuses as a delimiter error. Everything from a
/// `{` to the next `}` is the name, so a `}` on its own is plain text.
fn leaves_brace_open(pattern: &str) -> bool {
    pattern
        .chars()
        .fold(false, |open, letter| match (open, letter) {
            (false, '{') => true,
            (true, '}') => false,
            (open, _) => open,
        })
}

/// A box's text as a string literal, or why the step can't be written
/// while it is empty.
fn required(text: &str, missing: &'static str) -> Result<String, NotReady> {
    match text.is_empty() {
        true => Err(NotReady::Missing(missing)),
        false => Ok(quote(text)),
    }
}

/// `text` as a double-quoted nushell string.
fn quote(text: &str) -> String {
    nu_utils::escape_quote_string(text)
}

/// Substring's range, such as `2..5`, or `2..` to the end; both ends
/// count from 0 and are kept.
fn range(args: &Args) -> Result<String, NotReady> {
    let number = |text: &str, label| match text.trim() {
        "" => Ok(None),
        text => text
            .parse::<i64>()
            .map(Some)
            .map_err(|_| NotReady::NotNumber(label)),
    };
    let from = number(&args.first, "From")?;
    let to = number(&args.second, "To")?;
    match (from, to) {
        (None, None) => Err(NotReady::Missing("where to start or end")),
        (from, to) => Ok(format!(
            "{}..{}",
            from.unwrap_or(0),
            to.map(|to| to.to_string()).unwrap_or_default()
        )),
    }
}

/// A command that makes a table of each string, `split column` or
/// `parse`, as it runs on `target`. A table's column is made into columns
/// beside the others, row by row, so a row whose text doesn't match keeps
/// its place with nothing added.
fn pieces(target: &Target, command: &str) -> String {
    match target {
        Target::Column(name) => format!(
            "each {{|row| $row | merge ($row.{} | {command} | get 0? | default {{}}) }}",
            member(name)
        ),
        Target::Values => command.to_string(),
        Target::Text => format!("lines | {command}"),
    }
}

/// What the String Builder shows of a step run on the first few values: a
/// small grid, headed by its columns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    /// The columns' names.
    pub columns: Vec<String>,
    /// The rows' cells, as text.
    pub rows: Vec<Vec<String>>,
}

/// The first few values of a list, or the first lines of a string, to run
/// a step on for its preview.
///
/// # Arguments
///
/// * `value` - What the builder works on: a list, or one string.
pub fn sample(value: &Value) -> Value {
    match value {
        Value::List { vals, .. } => Value::list(
            vals.iter().take(SAMPLE_ROWS).cloned().collect(),
            value.span(),
        ),
        Value::String { val, .. } => Value::string(
            val.lines()
                .take(SAMPLE_LINES)
                .collect::<Vec<_>>()
                .join("\n"),
            value.span(),
        ),
        _ => value.clone(),
    }
}

/// The preview of a step run on a sample.
///
/// # Arguments
///
/// * `step` - The step that ran.
/// * `target` - What it worked on.
/// * `sample` - What it ran on, from [`sample`].
/// * `output` - What it made.
/// * `config` - The Session's config, for writing values as text.
pub fn preview(
    step: Step,
    target: &Target,
    sample: &Value,
    output: &Value,
    config: &Config,
) -> Preview {
    if step.pairs(target) {
        let befores = values_of(sample, target);
        let afters = values_of(output, target);
        return Preview {
            columns: vec!["Before".to_string(), "After".to_string()],
            rows: befores
                .iter()
                .zip(afters.iter())
                .map(|(before, after)| vec![shown(before, config), shown(after, config)])
                .collect(),
        };
    }
    let mut grid = grid(output, config);
    if let Target::Column(name) = target {
        grid.lead_with(name, &columns_of(sample));
    }
    grid.columns.truncate(PREVIEW_COLUMNS);
    for row in &mut grid.rows {
        row.truncate(PREVIEW_COLUMNS);
    }
    grid
}

impl Preview {
    /// Moves the column a step worked on to the front, then the columns it
    /// made, so a narrow panel still shows what the step did. The rest keep
    /// their order after them.
    fn lead_with(&mut self, worked_on: &str, before: &[&str]) {
        let rank = |name: &str| match (name == worked_on, before.contains(&name)) {
            (true, _) => 0,
            (false, false) => 1,
            (false, true) => 2,
        };
        let mut order: Vec<usize> = (0..self.columns.len()).collect();
        // A stable sort, so columns of one rank stay in the order they came.
        order.sort_by_key(|&index| rank(&self.columns[index]));
        // `mem::take` moves each cell out, leaving an empty string behind,
        // so nothing is copied.
        let reorder = |cells: &mut Vec<String>| {
            *cells = order
                .iter()
                .map(|&index| cells.get_mut(index).map(std::mem::take).unwrap_or_default())
                .collect();
        };
        reorder(&mut self.columns);
        self.rows.iter_mut().for_each(reorder);
    }
}

/// Every column the rows of a table have, in the order they first appear.
fn columns_of(value: &Value) -> Vec<&str> {
    let mut columns: Vec<&str> = Vec::new();
    let rows = value.as_list().unwrap_or_default();
    for name in rows
        .iter()
        .filter_map(|row| row.as_record().ok())
        .flat_map(|record| record.columns())
    {
        if !columns.contains(&name.as_str()) {
            columns.push(name);
        }
    }
    columns
}

/// The values a step works on: a column's cells, or a list's items.
fn values_of<'v>(value: &'v Value, target: &Target) -> Vec<&'v Value> {
    let Value::List { vals, .. } = value else {
        return vec![value];
    };
    match target {
        Target::Column(name) => vals
            .iter()
            .filter_map(|row| row.as_record().ok()?.get(name))
            .collect(),
        Target::Values | Target::Text => vals.iter().collect(),
    }
}

/// `value` laid out as a grid: a table's columns, a list's items, or a
/// string's lines.
fn grid(value: &Value, config: &Config) -> Preview {
    let single = |rows: Vec<String>| Preview {
        columns: vec!["Result".to_string()],
        rows: rows.into_iter().map(|cell| vec![cell]).collect(),
    };
    match value {
        Value::List { vals, .. } => {
            let rows: Vec<&Value> = vals.iter().take(SAMPLE_ROWS).collect();
            let mut columns: Vec<String> = Vec::new();
            for record in rows.iter().filter_map(|row| row.as_record().ok()) {
                for name in record.columns() {
                    if !columns.contains(name) {
                        columns.push(name.clone());
                    }
                }
            }
            if columns.is_empty() {
                return single(rows.iter().map(|item| shown(item, config)).collect());
            }
            let cells = rows
                .iter()
                .map(|row| {
                    columns
                        .iter()
                        .map(|name| {
                            row.as_record()
                                .ok()
                                .and_then(|record| record.get(name))
                                .map(|cell| plain(cell, config))
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .collect();
            Preview {
                columns,
                rows: cells,
            }
        }
        Value::String { val, .. } => single(
            val.lines()
                .take(SAMPLE_ROWS)
                .map(|line| line.to_string())
                .collect(),
        ),
        _ => single(vec![plain(value, config)]),
    }
}

/// A value as a preview's pair shows it: a string in quotes, so spaces at
/// its ends show.
fn shown(value: &Value, config: &Config) -> String {
    match value {
        Value::String { val, .. } => quote(val),
        _ => plain(value, config),
    }
}

/// A value as a cell shows it, on one line.
fn plain(value: &Value, config: &Config) -> String {
    value.to_abbreviated_string(config).replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nu_protocol::{Record, Span, record};

    fn args(first: &str) -> Args {
        Args {
            first: first.to_string(),
            ..Args::default()
        }
    }

    fn column(name: &str) -> Target {
        Target::Column(name.to_string())
    }

    #[test]
    fn tidy_steps_take_the_column_as_a_cell_path() {
        let none = Args::default();
        assert_eq!(
            Step::Trim.code(&none, &column("name")),
            Ok("str trim name".into())
        );
        assert_eq!(
            Step::Case(Case::Snake).code(&none, &column("a b")),
            Ok(r#"str snake-case "a b""#.into())
        );
        assert_eq!(
            Step::Case(Case::Upper).code(&none, &Target::Values),
            Ok("str upcase".into())
        );
    }

    #[test]
    fn replace_quotes_what_it_finds_and_writes_its_switches() {
        let replace = Args {
            first: r"\d+".to_string(),
            second: "#".to_string(),
            regex: true,
            all: true,
        };
        assert_eq!(
            Step::Replace.code(&replace, &column("v")),
            Ok(r##"str replace --all --regex "\\d+" "#" v"##.into())
        );
        assert_eq!(
            Step::Replace.code(&args("-"), &Target::Text),
            Ok(r#"str replace "-" """#.into())
        );
        assert_eq!(
            Step::Replace.code(&Args::default(), &Target::Text),
            Err(NotReady::Missing("the text to find"))
        );
    }

    #[test]
    fn substring_writes_a_range_open_at_an_empty_end() {
        let span = |first: &str, second: &str| Args {
            first: first.to_string(),
            second: second.to_string(),
            ..Args::default()
        };
        assert_eq!(
            Step::Substring.code(&span("1", "3"), &column("a")),
            Ok("str substring 1..3 a".into())
        );
        assert_eq!(
            Step::Substring.code(&span("2", ""), &Target::Values),
            Ok("str substring 2..".into())
        );
        assert_eq!(
            Step::Substring.code(&span("", "4"), &Target::Values),
            Ok("str substring 0..4".into())
        );
        assert_eq!(
            Step::Substring.code(&span("x", ""), &Target::Values),
            Err(NotReady::NotNumber("From"))
        );
        assert_eq!(
            Step::Substring.code(&span("", ""), &Target::Values),
            Err(NotReady::Missing("where to start or end"))
        );
    }

    #[test]
    fn keeping_rows_reads_a_quoted_column_from_the_row() {
        let text = args("x");
        assert_eq!(
            Step::Keep(Match::StartsWith).code(&text, &column("name")),
            Ok(r#"where name starts-with "x""#.into())
        );
        assert_eq!(
            Step::Keep(Match::Contains).code(&text, &column("a b")),
            Ok(r#"where ($it."a b" | str contains "x")"#.into())
        );
        assert_eq!(
            Step::Keep(Match::Regex).code(&text, &Target::Values),
            Ok(r#"where $it =~ "x""#.into())
        );
        assert_eq!(
            Step::Keep(Match::EndsWith).code(&text, &Target::Text),
            Ok(r#"lines | where $it ends-with "x""#.into())
        );
    }

    #[test]
    fn splitting_a_column_keeps_every_row_in_its_place() {
        let comma = args(",");
        assert_eq!(
            Step::SplitColumns.code(&comma, &column("a")),
            Ok(
                r#"each {|row| $row | merge ($row.a | split column "," | get 0? | default {}) }"#
                    .into()
            )
        );
        assert_eq!(
            Step::SplitColumns.code(&comma, &Target::Text),
            Ok(r#"lines | split column ",""#.into())
        );
        let pattern = Args {
            first: "(?<n>\\w+)".to_string(),
            regex: true,
            ..Args::default()
        };
        assert_eq!(
            Step::Parse.code(&pattern, &Target::Values),
            Ok(r#"parse --regex "(?<n>\\w+)""#.into())
        );
    }

    #[test]
    fn text_is_made_into_rows_before_it_is_split() {
        let none = Args::default();
        assert_eq!(Step::Lines.code(&none, &Target::Text), Ok("lines".into()));
        assert_eq!(
            Step::DetectColumns.code(&none, &Target::Values),
            Ok("str join (char nl) | detect columns".into())
        );
        assert_eq!(
            Step::From(Format::Csv).code(&none, &Target::Text),
            Ok("from csv".into())
        );
        assert_eq!(
            Step::Convert(Conversion::Detected).code(&none, &column("n")),
            Ok("update cells { detect type } n".into())
        );
    }

    #[test]
    fn steps_are_offered_only_where_they_work() {
        let offered = |target: &Target| -> Vec<&str> {
            Step::all()
                .into_iter()
                .filter(|step| step.offered(target) && step.group() == Group::Split)
                .map(Step::label)
                .collect()
        };
        assert_eq!(offered(&column("a")), ["Into columns", "Parse"]);
        assert_eq!(
            offered(&Target::Text),
            [
                "Lines",
                "Into rows",
                "Into columns",
                "Parse",
                "Detect columns"
            ]
        );
        assert!(!Step::Convert(Conversion::Int).offered(&Target::Text));
        assert!(!Step::From(Format::Json).offered(&Target::Values));
    }

    #[test]
    fn a_preview_pairs_each_value_with_what_it_became() {
        let span = Span::test_data();
        let row = |a: &str| Value::record(record! { "a" => Value::string(a, span) }, span);
        let sample = Value::list(vec![row(" x "), row("y")], span);
        let output = Value::list(vec![row("x"), row("y")], span);
        let shown = preview(
            Step::Trim,
            &column("a"),
            &sample,
            &output,
            &Config::default(),
        );
        assert_eq!(shown.columns, ["Before", "After"]);
        assert_eq!(shown.rows, [[r#"" x ""#, r#""x""#], [r#""y""#, r#""y""#]]);
    }

    #[test]
    fn a_preview_of_new_columns_shows_them_as_a_grid() {
        let span = Span::test_data();
        let output = Value::list(
            vec![
                Value::record(
                    record! { "n" => Value::string("x", span), "v" => Value::int(1, span) },
                    span,
                ),
                Value::record(record! { "n" => Value::string("p", span) }, span),
            ],
            span,
        );
        let sample = Value::string("x 1\np", span);
        let shown = preview(
            Step::Parse,
            &Target::Text,
            &sample,
            &output,
            &Config::default(),
        );
        assert_eq!(shown.columns, ["n", "v"]);
        assert_eq!(shown.rows, [["x", "1"], ["p", ""]]);
    }

    #[test]
    fn a_pattern_with_a_brace_left_open_is_not_ready() {
        let parse = |pattern: &str, regex: bool| {
            let args = Args {
                regex,
                ..args(pattern)
            };
            Step::Parse.code(&args, &Target::Values)
        };

        assert_eq!(parse("{first} {l", false), Err(NotReady::OpenBrace));
        assert_eq!(parse("{a}{b", false), Err(NotReady::OpenBrace));
        assert!(parse("{first} {last}", false).is_ok());
        assert!(parse("a}b {a{b}", false).is_ok());
        assert!(parse("x{2,", true).is_ok());
    }

    #[test]
    fn a_column_preview_leads_with_the_column_and_what_the_step_made() {
        let span = Span::test_data();
        let others = |row: &mut Record| {
            for extra in 0..PREVIEW_COLUMNS {
                row.push(format!("c{extra}"), Value::int(0, span));
            }
        };
        let mut before = record! { "id" => Value::int(1, span) };
        others(&mut before);
        before.push("name", Value::string("Ana Silva", span));
        let mut after = before.clone();
        after.push("first", Value::string("Ana", span));
        after.push("last", Value::string("Silva", span));
        let sample = Value::list(vec![Value::record(before, span)], span);
        let output = Value::list(vec![Value::record(after, span)], span);

        let shown = preview(
            Step::Parse,
            &column("name"),
            &sample,
            &output,
            &Config::default(),
        );

        assert_eq!(shown.columns.len(), PREVIEW_COLUMNS);
        assert_eq!(shown.columns[..4], ["name", "first", "last", "id"]);
        assert_eq!(shown.rows[0][..4], ["Ana Silva", "Ana", "Silva", "1"]);
    }

    #[test]
    fn a_sample_is_the_first_rows_or_lines() {
        let span = Span::test_data();
        let text: Vec<String> = (0..30).map(|line| line.to_string()).collect();
        let sampled = sample(&Value::string(text.join("\n"), span));
        assert_eq!(
            sampled.as_str().map(|text| text.lines().count()),
            Ok(SAMPLE_LINES)
        );
        let list = Value::list((0..9).map(|item| Value::int(item, span)).collect(), span);
        assert_eq!(sample(&list).as_list().map(<[Value]>::len), Ok(SAMPLE_ROWS));
    }
}

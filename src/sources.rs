//! The Sources Panel's model: where data a Session can open lives, from the
//! files in its directory to SQLite tables, the `stor` database and polars
//! dataframes, with the code that opens each.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use nu_protocol::{Config, Span, Value, VarId};
use rusqlite::{Connection, OpenFlags};

use crate::engine::Snapshot;
use crate::refine::{member, nu_quote, nu_string};

/// A group of Sources in the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    /// Data files in the Session's directory.
    Files,
    /// SQLite files there, with their tables.
    Databases,
    /// The in-memory database `stor` keeps.
    Stor,
    /// Polars dataframes held in variables.
    Frames,
}

impl Section {
    /// Every section, in the order the panel lists them.
    pub const ALL: [Self; 4] = [Self::Files, Self::Databases, Self::Stor, Self::Frames];

    /// Its heading.
    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Databases => "SQLite",
            Self::Stor => "stor",
            Self::Frames => "Dataframes",
        }
    }
}

/// Something that holds data, or a part of one, such as a table's column.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    /// Its name, such as `orders.csv`, `users` or `$df`.
    pub name: String,
    /// What it is, such as its size or a column's type.
    pub detail: String,
    /// The code a click writes.
    pub code: String,
    /// Its parts, such as a database's tables.
    pub children: Vec<Source>,
}

/// Everything the panel lists.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    /// Each section that has something in it, in [`Section::ALL`]'s order.
    pub sections: Vec<(Section, Vec<Source>)>,
    /// Whether some dataframe's columns wait for leave to ask polars.
    pub frames_unread: bool,
}

/// A column's name and type.
type Column = (String, String);

/// A table or view of a SQLite database.
#[derive(Clone, Debug, PartialEq)]
struct Table {
    name: String,
    view: bool,
    columns: Vec<Column>,
}

/// What a file's tables or a dataframe's columns were, or why they
/// couldn't be read.
type Read<T> = Arc<Result<Vec<T>, String>>;

/// What scans read before, kept so the next reads only what changed.
#[derive(Clone, Default)]
pub struct Cache {
    /// Each SQLite file's tables, with the modification time they were
    /// read at.
    databases: HashMap<PathBuf, (SystemTime, Read<Table>)>,
    /// Each dataframe variable's columns, with the bytes the plugin keeps
    /// for the frame they were read from, which change when the variable
    /// holds another frame.
    frames: HashMap<VarId, (Vec<u8>, Read<Column>)>,
}

/// What a scan looks at.
pub struct Scan {
    /// The directory whose files it lists.
    pub cwd: PathBuf,
    /// The Session, for its variables and config.
    pub snapshot: Snapshot,
    /// Whether it may ask the polars plugin for dataframes' columns.
    pub read_frames: bool,
}

/// How a data file is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opener {
    /// `open`, which reads it as a table.
    Open,
    /// `open --raw | from json --objects`, for a JSON value on each line.
    JsonLines,
    /// `polars open`, for formats only the polars plugin reads.
    Polars,
    /// A SQLite database.
    Sqlite,
}

/// The first bytes of every SQLite database file.
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// Lists where data lives, reading only SQLite files that changed since
/// the last scan, and dataframes' columns only when `scan` allows it.
///
/// # Arguments
///
/// * `scan` - The directory and Session to look at.
/// * `cache` - What earlier scans read; updated with what this one reads.
///
/// # Returns
///
/// The sections that have something in them.
pub fn scan(scan: &Scan, cache: &mut Cache) -> Listing {
    let config = scan.snapshot.stack.get_config(&scan.snapshot.engine_state);
    let (files, databases) = files(&scan.cwd, &config, &mut cache.databases);
    let (frames, frames_unread) = frames(&scan.snapshot, scan.read_frames, &mut cache.frames);
    let sections = [
        (Section::Files, files),
        (Section::Databases, databases),
        (Section::Stor, stor()),
        (Section::Frames, frames),
    ];
    Listing {
        sections: sections
            .into_iter()
            .filter(|(_, sources)| !sources.is_empty())
            .collect(),
        frames_unread,
    }
}

/// How a file is opened, if it holds data jake can show as a table.
fn opener(path: &Path) -> Option<Opener> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "csv" | "tsv" | "json" | "nuon" | "xlsx" | "ods" => Some(Opener::Open),
        "jsonl" | "ndjson" => Some(Opener::JsonLines),
        "parquet" | "arrow" | "feather" | "ipc" | "avro" => Some(Opener::Polars),
        "db" | "sqlite" | "sqlite3" | "db3" => is_sqlite(path).then_some(Opener::Sqlite),
        _ => None,
    }
}

/// Whether a file starts as a SQLite database does; a `.db` file may be
/// something else.
fn is_sqlite(path: &Path) -> bool {
    let mut header = [0; SQLITE_HEADER.len()];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok_and(|()| &header == SQLITE_HEADER)
}

/// A size as the Session's config writes file sizes.
fn size_text(bytes: u64, config: &Config) -> String {
    Value::filesize(i64::try_from(bytes).unwrap_or(i64::MAX), Span::unknown())
        .to_expanded_string("", config)
}

/// The data files and SQLite databases in a directory, by name, forgetting
/// cached databases that are gone.
fn files(
    cwd: &Path,
    config: &Config,
    cache: &mut HashMap<PathBuf, (SystemTime, Read<Table>)>,
) -> (Vec<Source>, Vec<Source>) {
    let mut found: Vec<(PathBuf, Opener, u64, SystemTime)> = std::fs::read_dir(cwd)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !name.starts_with('.'))
        })
        .filter_map(|path| {
            let opener = opener(&path)?;
            // `fs::metadata` follows a link to the file it names.
            let metadata = std::fs::metadata(&path)
                .ok()
                .filter(|meta| meta.is_file())?;
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((path, opener, metadata.len(), modified))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    cache.retain(|path, _| found.iter().any(|(found, ..)| found == path));
    let (mut files, mut databases) = (Vec::new(), Vec::new());
    for (path, opener, bytes, modified) in found {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let quoted = nu_quote(Path::new(&name));
        let code = match opener {
            Opener::Open | Opener::Sqlite => format!("open {quoted}"),
            Opener::JsonLines => format!("open --raw {quoted} | from json --objects"),
            Opener::Polars => format!("polars open {quoted}"),
        };
        let mut source = Source {
            name,
            detail: size_text(bytes, config),
            code,
            children: Vec::new(),
        };
        if opener != Opener::Sqlite {
            files.push(source);
            continue;
        }
        let tables = match cache.get(&path) {
            Some((read_at, tables)) if *read_at == modified => tables.clone(),
            Some(_) | None => {
                let tables = Arc::new(read_database(&path));
                cache.insert(path, (modified, tables.clone()));
                tables
            }
        };
        match tables.as_ref() {
            Ok(tables) => source.children = table_sources(tables, &source.code),
            Err(err) => source.detail = format!("can't read: {err}"),
        }
        databases.push(source);
    }
    (files, databases)
}

/// A SQLite file's tables, opened read-only so listing them changes
/// nothing.
fn read_database(path: &Path) -> Result<Vec<Table>, String> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| err.to_string())?;
    // A writer holding the file waits this long before the read gives up.
    connection
        .busy_timeout(Duration::from_millis(250))
        .map_err(|err| err.to_string())?;
    tables(&connection).map_err(|err| err.to_string())
}

/// The tables and views of a database, by name, with their columns.
fn tables(connection: &Connection) -> rusqlite::Result<Vec<Table>> {
    let mut names = connection.prepare(
        "SELECT name, type = 'view' FROM sqlite_master \
         WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let mut columns = connection.prepare("SELECT name, type FROM pragma_table_info(?1)")?;
    let names = names
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    names
        .into_iter()
        .map(|(name, view)| {
            let columns = columns
                .query_map([&name], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<Vec<Column>>>()?;
            Ok(Table {
                name,
                view,
                columns,
            })
        })
        .collect()
}

/// A SQL identifier, quoted so keywords such as `order` and names with
/// spaces read as names.
fn sql_name(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A database's tables as Sources under the code that opens it, such as
/// `open app.db` or `stor open`.
fn table_sources(tables: &[Table], database: &str) -> Vec<Source> {
    tables
        .iter()
        .map(|table| Source {
            name: table.name.clone(),
            detail: match (table.view, table.columns.len()) {
                (true, _) => "view".to_string(),
                (false, 1) => "1 column".to_string(),
                (false, count) => format!("{count} columns"),
            },
            code: format!("{database} | get {}", member(&table.name)),
            children: table
                .columns
                .iter()
                .map(|(column, kind)| {
                    let sql = format!("select {} from {}", sql_name(column), sql_name(&table.name));
                    Source {
                        name: column.clone(),
                        detail: kind.to_lowercase(),
                        code: format!("{database} | query db {}", nu_string(&sql)),
                        children: Vec::new(),
                    }
                })
                .collect(),
        })
        .collect()
}

/// The tables `stor` holds. Read through nushell's own connection to the
/// in-memory database, which it guards for the whole process.
fn stor() -> Vec<Source> {
    let Ok(connection) =
        nu_command::open_sqlite_db(Path::new(nu_command::MEMORY_DB), Span::unknown())
    else {
        return Vec::new();
    };
    // `*connection` is the connection the guard holds; `&` borrows it.
    tables(&connection)
        .map(|tables| table_sources(&tables, "stor open"))
        .unwrap_or_default()
}

/// What a polars value is, by the name its plugin gives its type: only
/// dataframes and lazyframes hold rows.
fn frame_kind(type_name: &str) -> Option<&'static str> {
    match type_name {
        "polars_dataframe" => Some("dataframe"),
        "polars_lazyframe" => Some("lazyframe"),
        _ => None,
    }
}

/// The dataframes the Session's variables hold, by name, with their
/// columns when polars may be asked or was before.
fn frames(
    snapshot: &Snapshot,
    read: bool,
    cache: &mut HashMap<VarId, (Vec<u8>, Read<Column>)>,
) -> (Vec<Source>, bool) {
    let (engine_state, stack) = (snapshot.engine_state.as_ref(), snapshot.stack.as_ref());
    let held: HashMap<VarId, (&'static str, &Value)> = stack
        .vars
        .iter()
        .filter_map(|(id, value)| match value {
            Value::Custom { val, .. } => Some((*id, (frame_kind(&val.type_name())?, value))),
            _ => None,
        })
        .collect();
    let mut named: Vec<(String, VarId)> = engine_state
        .active_overlays(&[])
        .flat_map(|overlay| overlay.vars.iter())
        .filter(|(_, id)| held.contains_key(id))
        .map(|(name, id)| (String::from_utf8_lossy(name).into_owned(), *id))
        .collect();
    named.sort();
    named.dedup_by(|a, b| a.0 == b.0);
    cache.retain(|id, _| held.contains_key(id));
    let mut unread = false;
    let config = stack.get_config(engine_state);
    let sources = named
        .into_iter()
        .filter_map(|(name, id)| {
            let (kind, value) = *held.get(&id)?;
            let name = match name.starts_with('$') {
                true => name,
                false => format!("${name}"),
            };
            let identity = frame_identity(value);
            let cached = cache
                .get(&id)
                .filter(|(read_from, _)| *read_from == identity);
            let columns = match (cached, read) {
                (Some((_, columns)), _) => Some(columns.clone()),
                (None, true) => {
                    let columns = Arc::new(frame_columns(snapshot, value, &config));
                    cache.insert(id, (identity, columns.clone()));
                    Some(columns)
                }
                (None, false) => {
                    unread = true;
                    None
                }
            };
            let mut source = Source {
                detail: kind.to_string(),
                code: name.clone(),
                name,
                children: Vec::new(),
            };
            match columns.as_deref() {
                Some(Ok(columns)) => {
                    source.children = columns
                        .iter()
                        .map(|(column, kind)| Source {
                            name: column.clone(),
                            detail: kind.clone(),
                            code: format!("{} | polars select {}", source.code, member(column)),
                            children: Vec::new(),
                        })
                        .collect();
                }
                Some(Err(err)) => source.detail = format!("can't read: {err}"),
                None => {}
            }
            Some(source)
        })
        .collect();
    (sources, unread)
}

/// What tells one frame from another: the bytes the plugin keeps for it,
/// which name the frame it holds.
fn frame_identity(frame: &Value) -> Vec<u8> {
    match frame {
        Value::Custom { val, .. } => val
            .as_any()
            .downcast_ref::<nu_plugin_engine::PluginCustomValueWithSource>()
            // `data` is the plugin's value's, which the wrapper derefs to.
            .map(|plugin| plugin.data().to_vec())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// A dataframe's columns, as `polars schema` gives them.
fn frame_columns(
    snapshot: &Snapshot,
    frame: &Value,
    config: &Config,
) -> Result<Vec<Column>, String> {
    let schema = crate::copy::eval_value(snapshot, frame.clone(), "polars schema")
        .map_err(|err| err.to_string())?;
    let record = schema.into_record().map_err(|err| err.to_string())?;
    Ok(record
        .into_iter()
        .map(|(column, kind)| (column, kind.to_expanded_string(", ", config)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of its own under the system's temporary one.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jake-sources-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    fn database(path: &Path) {
        let connection = Connection::open(path).expect("database");
        connection
            .execute_batch(
                "CREATE TABLE users (id INTEGER, \"full name\" TEXT);
                 CREATE TABLE \"order\" (id INTEGER);
                 CREATE VIEW names AS SELECT \"full name\" FROM users;",
            )
            .expect("tables");
    }

    #[test]
    fn files_list_by_name_and_open_as_their_format_needs() {
        let dir = scratch("files");
        for name in ["b.csv", "a.parquet", "c.jsonl", "notes.md", ".hidden.csv"] {
            std::fs::write(dir.join(name), "x").expect("file");
        }
        std::fs::write(dir.join("fake.db"), "not sqlite").expect("file");

        let (files, databases) = files(&dir, &Config::default(), &mut HashMap::new());

        let codes: Vec<&str> = files.iter().map(|file| file.code.as_str()).collect();
        assert_eq!(
            codes,
            [
                "polars open 'a.parquet'",
                "open 'b.csv'",
                "open --raw 'c.jsonl' | from json --objects"
            ]
        );
        assert!(databases.is_empty());
    }

    #[test]
    fn a_database_lists_its_tables_and_columns_with_code_that_reads_them() {
        let dir = scratch("database");
        database(&dir.join("app.db"));

        let (_, databases) = files(&dir, &Config::default(), &mut HashMap::new());

        let app = &databases[0];
        assert_eq!(app.code, "open 'app.db'");
        let names: Vec<(&str, &str)> = app
            .children
            .iter()
            .map(|table| (table.name.as_str(), table.detail.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("names", "view"),
                ("order", "1 column"),
                ("users", "2 columns")
            ]
        );
        let users = &app.children[2];
        assert_eq!(users.code, "open 'app.db' | get users");
        assert_eq!(
            users.children[1].code,
            r#"open 'app.db' | query db 'select "full name" from "users"'"#
        );
    }

    #[test]
    fn the_code_reads_what_it_names() {
        let dir = scratch("runs");
        database(&dir.join("app.db"));
        let (_, databases) = files(&dir, &Config::default(), &mut HashMap::new());
        let snapshot = crate::engine::test_snapshot();
        let run = |code: &str| {
            crate::copy::run_pipeline(
                &snapshot,
                Value::test_nothing(),
                &format!("cd '{}'; {code} | length", dir.display()),
            )
            .expect("runs")
        };

        let table = run(&databases[0].children[1].code);
        let column = run(&databases[0].children[2].children[1].code);

        assert_eq!((table.as_str(), column.as_str()), ("0", "0"));
    }

    #[test]
    fn a_database_is_read_again_only_once_it_changes() {
        let dir = scratch("cache");
        let path = dir.join("app.db");
        database(&path);
        let mut cache = HashMap::new();
        files(&dir, &Config::default(), &mut cache);
        let stale = Arc::new(Ok(Vec::new()));
        let modified = cache[&path].0;
        cache.insert(path.clone(), (modified, stale));

        let (_, unchanged) = files(&dir, &Config::default(), &mut cache);
        cache.insert(
            path.clone(),
            (SystemTime::UNIX_EPOCH, Arc::new(Ok(Vec::new()))),
        );
        let (_, changed) = files(&dir, &Config::default(), &mut cache);

        assert!(unchanged[0].children.is_empty());
        assert_eq!(changed[0].children.len(), 3);
    }

    #[test]
    fn stor_lists_the_tables_the_session_stored() {
        let snapshot = crate::engine::test_snapshot();
        let store = |code: &str| {
            crate::copy::run_pipeline(&snapshot, Value::test_nothing(), code).expect("runs")
        };
        // `stor` is one database for the whole process, which other tests
        // share, so this one keeps to a table of its own.
        store("stor create -t jake_sources_test -c {x: int}");

        let listed = stor();
        store("stor delete -t jake_sources_test");

        let table = listed
            .iter()
            .find(|table| table.name == "jake_sources_test")
            .expect("listed");
        assert_eq!(table.code, "stor open | get jake_sources_test");
    }

    #[test]
    fn only_dataframes_and_lazyframes_hold_rows() {
        assert_eq!(frame_kind("polars_dataframe"), Some("dataframe"));
        assert_eq!(frame_kind("polars_lazyframe"), Some("lazyframe"));
        assert_eq!(frame_kind("polars_expression"), None);
    }

    #[test]
    fn sql_names_are_always_quoted() {
        assert_eq!(sql_name("order"), "\"order\"");
        assert_eq!(sql_name("a\"b"), "\"a\"\"b\"");
    }
}

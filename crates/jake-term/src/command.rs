//! What to run: program, arguments, environment, stdin and terminal size.

use std::ffi::OsString;
use std::fmt;
use std::io::{self, PipeWriter, Read};
use std::path::PathBuf;

use crate::Size;

/// Where the program's stdin comes from.
pub enum Stdin {
    /// The terminal itself: keys sent with [`crate::Session::write_input`] are what it reads.
    Terminal,
    /// A pipe fed from this reader on a background thread, as in `help ls | ^less`. The
    /// terminal stays the controlling terminal, so the program can still read keys from
    /// `/dev/tty`.
    ///
    /// `Box<dyn Read + Send>` is a heap-allocated value of any type that implements `Read`
    /// and may move to another thread; Python's duck typing does this implicitly.
    Pipe(Box<dyn Read + Send>),
}

impl fmt::Debug for Stdin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Terminal => formatter.write_str("Terminal"),
            Self::Pipe(_) => formatter.write_str("Pipe(..)"),
        }
    }
}

/// A program to run in a [`crate::Session`], built up builder style:
///
/// ```no_run
/// use jake_term::{Command, Size};
///
/// let cmd = Command::new("ls")
///     .args(["-l"])
///     .cwd("/tmp")
///     .envs(std::env::vars_os())
///     .size(Size { cols: 100, rows: 30 });
/// ```
#[derive(Debug)]
pub struct Command {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<Arg>,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) env: Vec<(OsString, OsString)>,
    pub(crate) stdin: Stdin,
    size: Size,
}

/// One argument, and whether it goes to the program as given.
#[derive(Debug)]
pub(crate) enum Arg {
    /// An argument the platform quotes as needed.
    Plain(OsString),
    /// Windows only: text added to the command line verbatim, for programs such as `cmd.exe`
    /// that parse it their own way.
    #[cfg_attr(not(windows), allow(dead_code))]
    Raw(OsString),
}

impl Command {
    /// Start describing a run of `program`.
    ///
    /// # Arguments
    ///
    /// * `program` - A path, or a bare name looked up in the `PATH` passed with [`Self::envs`].
    ///
    /// # Returns
    ///
    /// A command with no arguments, an empty environment, the app's working directory,
    /// [`Stdin::Terminal`] and an 80x24 terminal.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            stdin: Stdin::Terminal,
            size: Size::default(),
        }
    }

    /// Append arguments.
    ///
    /// # Arguments
    ///
    /// * `args` - Anything iterable whose items convert into `OsString`, e.g. `["-l", "-a"]`.
    ///
    /// # Returns
    ///
    /// The updated command.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args
            .extend(args.into_iter().map(|arg| Arg::Plain(arg.into())));
        self
    }

    /// Append text to the command line exactly as given, without quoting, as
    /// `std::os::windows::process::CommandExt::raw_arg` does. Programs such as `cmd.exe` parse
    /// their command line by their own rules, so the caller quotes for them.
    ///
    /// # Arguments
    ///
    /// * `arg` - The text, separated from the previous argument by a space.
    ///
    /// # Returns
    ///
    /// The updated command.
    #[cfg(windows)]
    pub fn raw_arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(Arg::Raw(arg.into()));
        self
    }

    /// Set the working directory.
    ///
    /// # Arguments
    ///
    /// * `dir` - Directory the program starts in.
    ///
    /// # Returns
    ///
    /// The updated command.
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Add environment variables. Together they are the program's *complete* environment:
    /// nothing is inherited from the app. `TERM=xterm-256color` and `COLORTERM=truecolor` are
    /// always set on top, overriding any value given here.
    ///
    /// # Arguments
    ///
    /// * `vars` - `(name, value)` pairs, e.g. `std::env::vars_os()`.
    ///
    /// # Returns
    ///
    /// The updated command.
    pub fn envs<I, K, V>(mut self, vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        self.env.extend(
            vars.into_iter()
                .map(|(key, value)| (key.into(), value.into())),
        );
        self
    }

    /// Choose where stdin comes from.
    ///
    /// # Arguments
    ///
    /// * `stdin` - The terminal (default) or a pipe fed from a reader.
    ///
    /// # Returns
    ///
    /// The updated command.
    pub fn stdin(mut self, stdin: Stdin) -> Self {
        self.stdin = stdin;
        self
    }

    /// Set the initial terminal size.
    ///
    /// # Arguments
    ///
    /// * `size` - Columns and rows; clamped to at least 2x1.
    ///
    /// # Returns
    ///
    /// The updated command.
    pub fn size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    /// The initial terminal size, clamped to what the emulator supports.
    pub(crate) fn clamped_size(&self) -> Size {
        self.size.clamped()
    }
}

/// Copies a [`Stdin::Pipe`] reader into the program's stdin pipe.
pub(crate) struct StdinFeed {
    source: Box<dyn Read + Send>,
    pipe: PipeWriter,
}

impl StdinFeed {
    /// A feeder that copies `source` into `pipe`.
    pub(crate) fn new(source: Box<dyn Read + Send>, pipe: PipeWriter) -> Self {
        Self { source, pipe }
    }

    /// Copy until the reader ends, then close the pipe so the program sees EOF. A write error
    /// means the program stopped reading or exited, which is not a failure.
    pub(crate) fn run(mut self) {
        let _ = io::copy(&mut self.source, &mut self.pipe);
    }
}

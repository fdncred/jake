//! Run a program in a pseudo-terminal and keep an emulated screen of it.
//!
//! [`Session::spawn`] starts a program whose controlling terminal, stdout and stderr are a
//! pseudo-terminal (PTY). Everything the program prints goes through Ghostty's terminal emulator,
//! libghostty-vt, on a thread of its own, and [`Session::snapshot`] hands the emulated screen out
//! as plain data for painting. [`keys::encode`] turns key presses into the bytes terminal programs
//! expect.
//!
//! The crate knows nothing about GPUI or Nushell. On Unix the terminal is a pseudo-terminal
//! from `openpty`; on Windows it is a pseudo console (ConPTY).

#![warn(missing_docs)]

mod command;
mod emulator;
pub mod keys;
#[cfg(unix)]
mod pty;
mod screen;
mod session;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

// `sys` names the platform's backend, so the shared code reads the same on every platform.
#[cfg(unix)]
use unix as sys;
#[cfg(windows)]
use windows as sys;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

pub use command::{Command, Stdin};
pub use screen::{Color, Cursor, Line, Modes, Snapshot, Span, Style, plain_text};
pub use session::Session;

/// A terminal size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Size {
    /// Number of columns (cells per row).
    pub cols: u16,
    /// Number of visible rows.
    pub rows: u16,
}

impl Size {
    /// The smallest grid the emulator supports: two columns, so a wide character fits, by one row.
    fn clamped(self) -> Self {
        Self {
            cols: self.cols.max(2),
            rows: self.rows.max(1),
        }
    }
}

impl Default for Size {
    /// The classic 80x24 terminal.
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

/// Everything that can go wrong while starting or driving a [`Session`].
#[derive(Debug, thiserror::Error)]
pub enum TermError {
    /// Opening or configuring the pseudo-terminal failed.
    #[error("failed to set up a pseudo-terminal")]
    Pty(#[source] io::Error),
    /// Creating one of the session's internal pipes failed.
    #[error("failed to create a pipe")]
    Pipe(#[source] io::Error),
    /// The program could not be started: not found, not executable, bad working directory, ...
    #[error("failed to start `{}`", program.display())]
    Spawn {
        /// The program that was asked for.
        program: PathBuf,
        /// Why the OS refused.
        #[source]
        source: io::Error,
    },
    /// The OS refused to start one of the session's background threads.
    #[error("failed to start a session thread")]
    Thread(#[source] io::Error),
    /// The program has already exited, so it can't take input.
    #[error("the program has exited")]
    Exited,
    /// Waiting for the program to exit failed. `Arc` lets every caller of
    /// [`Session::wait`] receive the same underlying OS error.
    #[error("failed to wait for the program")]
    Wait(#[source] Arc<io::Error>),
}

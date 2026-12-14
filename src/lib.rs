//! jake: a graphical Nushell REPL.
//!
//! A full Nushell session runs in process on its own thread ([`engine`]).
//! Its output becomes typed blocks ([`model`]) that the UI ([`ui`]) draws
//! graphically, with plain text under every block for copying.

pub mod agent;
pub mod ansi;
pub mod ask;
pub mod bash;
pub mod chart;
pub mod checklist;
pub mod completion;
#[cfg(windows)]
pub mod console;
pub mod copy;
pub mod diff;
pub mod effects;
pub mod engine;
pub mod files;
pub mod format;
pub mod frame;
pub mod help;
pub mod history;
pub mod icon;
pub mod join;
pub mod launch;
pub mod live;
pub mod loaded;
pub mod model;
pub mod notebook;
pub mod origin;
pub mod picture;
pub mod pivot;
pub mod polars;
pub mod profile;
pub mod reads_as;
pub mod refine;
pub mod scope;
pub mod script;
pub mod scrub;
pub mod settings;
pub mod sources;
pub mod stages;
pub mod stdio;
pub mod strings;
pub mod structure;
pub mod trace;
pub mod tutorial;
pub mod ui;

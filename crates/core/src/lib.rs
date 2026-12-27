//! wpm: a package manager for the tools that make Windows better.
//!
//! A package is a GitHub repository with a `.wpm` file at its root. A version is a release of that
//! repository, and what gets installed is one file of that release. There is no registry.
//!
//! This crate plans and carries out installs, updates and removals. The `.wpm` file itself is read
//! by `wpm-manifest`, whose modules are passed on here.
//!
//! Nothing here writes to the terminal. What there is to say goes through `Ctx::say` or an error, and
//! may hold any character a package put there: whoever shows it cleans it with `text::clean`.
#![deny(clippy::print_stdout, clippy::print_stderr)]
pub mod github;
pub mod install;
pub mod limits;
mod links;
pub mod source;
pub mod state;
mod unpack;
pub use wpm_manifest::{manifest, paths, text};

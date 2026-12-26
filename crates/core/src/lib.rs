//! wpm: a package manager for the tools that make Windows better.
//!
//! A package is a GitHub repository with a `.wpm` file at its root. A version is a release of that
//! repository, and what gets installed is one file of that release. There is no registry.
//!
//! This crate plans and carries out installs, updates and removals. The `.wpm` file itself is read
//! by `wpm-manifest`, whose modules are passed on here.
pub mod github;
pub mod install;
pub mod source;
pub mod state;
pub use wpm_manifest::{manifest, paths};

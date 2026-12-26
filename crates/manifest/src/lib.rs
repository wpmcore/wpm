//! The `.wpm` file and the paths a package may ask for.
//!
//! No network and no changes to the disk: the command line, the index and the website all read
//! packages through this crate, so it must build everywhere, the browser included.
pub mod manifest;
pub mod paths;
pub mod text;

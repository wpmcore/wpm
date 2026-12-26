//! The one way out to the terminal. Almost every line holds text from a package or from GitHub, so
//! every line is cleaned as a whole, and no line can end before wpm ends it.
//! Clippy refuses `println!` and the like everywhere else in the program.
#![allow(clippy::print_stdout, clippy::print_stderr)]
use std::io::Write;
use wpm_core::text::clean;

/// Like `println!`, for one line.
macro_rules! line {
    ($($arg:tt)*) => { $crate::out::write_line(&format!($($arg)*)) };
}
pub(crate) use line;

pub fn write_line(text: &str) {
    println!("{}", clean(text));
}

pub fn write_error(text: &str) {
    eprintln!("error: {}", clean(text));
}

/// Leaves the cursor behind the question.
pub fn write_question(text: &str) -> std::io::Result<()> {
    print!("{} ", clean(text));
    std::io::stdout().flush()
}

//! How much wpm takes from outside. Whoever publishes a package decides how large its files are and how many
//! there are; these are the limits, and nothing in a package can raise them.
use anyhow::{bail, Context, Result};
use std::io::Read;

/// One file of a release. Protects the disk and the connection from a download without end.
pub const MOST_DOWNLOADED: u64 = 1 << 30;
/// All files of one zip together, in bytes written. Protects the disk from a small zip that unpacks to a huge one.
pub const MOST_UNPACKED: u64 = 4 << 30;
/// The entries of one zip, and the files and folders it makes. Protects memory, and the disk from more tiny files than anybody can delete again.
pub const MOST_ENTRIES: usize = 100_000;
/// The characters of a path inside a zip. Protects from files that other programs cannot open or delete.
pub const LONGEST_PATH: usize = 240;
/// The `.wpm` file, in bytes. Protects memory, and the reader of the plan.
pub const LARGEST_MANIFEST: u64 = 64 << 10;
/// One JSON answer from GitHub, in bytes. Protects memory.
pub const LARGEST_ANSWER: u64 = 8 << 20;
/// The packages of one plan that the user did not name. Protects from a chain of dependencies that keeps wpm
/// asking for ever. What the user names is no stranger's doing, and has no limit.
pub const MOST_DEPENDENCIES: usize = 64;
/// The redirects one request follows. Protects from being sent round in circles.
pub const MOST_REDIRECTS: u32 = 5;

/// Reads all there is, but no more than this many bytes. `what` names it in an error.
pub fn read(from: impl Read, most: u64, what: &str) -> Result<Vec<u8>> {
    let mut all = vec![];
    // One more than allowed is enough to know.
    from.take(most.saturating_add(1))
        .read_to_end(&mut all)
        .with_context(|| format!("{what} cannot be read"))?;
    if all.len() as u64 > most {
        bail!("{what} is larger than {}", amount(most));
    }
    Ok(all)
}

/// A limit as text.
pub fn amount(bytes: u64) -> String {
    for (unit, name) in [(1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if bytes >= unit && bytes.is_multiple_of(unit) {
            return format!("{} {name}", bytes / unit);
        }
    }
    format!("{bytes} bytes")
}

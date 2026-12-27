//! Links on the disk: what is one, and how it goes without anything happening to what it leads to.
//! Every place that deletes, empties, moves, copies or goes through a folder asks here.
use std::io::{ErrorKind, Result};
use std::path::{Path, PathBuf};

/// Whether this is a link: a symbolic link, a junction, or anything else Windows marks as standing for another
/// place. A hard link is a file like any other, and what is not there is no link.
pub fn is_link(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        // On Windows the library goes by that mark (the "name surrogate" bit), which junctions have as well.
        Ok(about) => Ok(about.is_symlink()),
        // Nor is what cannot be there, as the system has no such names.
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// Where a link says it leads, for the user to read. What is there is not looked at.
pub fn leads_to(link: &Path) -> String {
    match link.read_link() {
        Ok(to) => shown(&to),
        Err(_) => "a place that cannot be read".into(),
    }
}

/// A path as people write it: Windows puts `\\?\` before some it gives back.
pub fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

/// The first link on the way from a folder to something in it, which may be that itself.
/// What cannot be looked at counts as one, as nobody can tell where it leads.
pub fn on_the_way(folder: &Path, inside: &Path) -> Option<PathBuf> {
    let mut at = folder.to_path_buf();
    for part in inside.components() {
        at.push(part);
        if is_link(&at).unwrap_or(true) {
            return Some(at);
        }
    }
    None
}

/// Removes a link or a file, and never what a link leads to. A folder is an error.
pub fn remove_one(path: &Path) -> Result<()> {
    // To Windows a link to a folder is a folder, and an empty one.
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if path.symlink_metadata()?.file_type().is_symlink_dir() {
            return std::fs::remove_dir(path);
        }
    }
    std::fs::remove_file(path)
}

/// Removes a link, and leaves anything else alone. This is for before a file is written: through a link, what that
/// leads to would be written over.
pub fn unlink(path: &Path) -> Result<()> {
    if is_link(path)? {
        remove_one(path)?;
    }
    Ok(())
}

/// Makes room at a path: a link goes, a folder goes with what is in it, and no link is followed.
pub fn clear(path: &Path) -> Result<()> {
    if !is_link(path)? && path.is_dir() {
        // This removes the links in the folder and does not go through them.
        return std::fs::remove_dir_all(path);
    }
    match remove_one(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

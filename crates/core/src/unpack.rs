//! Unpacking a zip. Everything in it is a stranger's: its names, its sizes and how many there are.
use crate::limits::{amount, LONGEST_PATH};
use anyhow::{bail, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Unpacks a zip, `most` bytes and `entries` entries at most. The folders it makes count as entries, listed or not. An entry that points outside the folder ends it: such a file was made
/// to do harm. What was unpacked until then stays; the caller deletes it.
pub(crate) fn unzip(file: &Path, to: &Path, strip: usize, most: u64, entries: usize) -> Result<()> {
    let mut from = File::open(file)?;
    let length = from.metadata()?.len();
    let claimed = claimed_entries(&mut from, length)?;
    if claimed > entries as u64 {
        bail!("it holds more than {entries} entries, the most wpm unpacks");
    }
    let mut zip = zip::ZipArchive::new(from)?;
    if zip.len() > entries {
        bail!("it holds more than {entries} entries, the most wpm unpacks");
    }
    let (mut read, mut written, mut made) = (0u64, 0u64, 0);
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry
            .name()
            .map(|n| n.into_owned())
            .unwrap_or_else(|_| format!("entry {i}"));
        if name.trim_end_matches('/').chars().count() > LONGEST_PATH {
            let start: String = name.chars().take(60).collect();
            bail!("it holds a path of more than {LONGEST_PATH} characters: {start}…");
        }
        let Some(inside) = entry.enclosed_name() else {
            bail!("it holds a file that would land outside its folder: {name}")
        };
        let rel: PathBuf = inside.components().skip(strip).collect();
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = to.join(&rel);
        let folder = if entry.is_dir() {
            Some(out.as_path())
        } else {
            made += 1;
            out.parent()
        };
        if let Some(folder) = folder {
            // Counted before they are made. A path of 240 characters can stand for more than a hundred.
            made += folder.ancestors().take_while(|f| !f.is_dir()).count();
            if made > entries {
                bail!("with the folders its paths make, it holds more than {entries} entries, the most wpm unpacks");
            }
            std::fs::create_dir_all(folder)?;
        }
        if entry.is_dir() {
            continue;
        }
        // Data that unpacks to nothing can be long to read, and many entries can point to the same.
        read = read.saturating_add(entry.compressed_size());
        if read > length {
            bail!("its entries share their data, which an honest zip has no use for");
        }
        let left = most - written;
        let got = std::io::copy(
            &mut entry.by_ref().take(left.saturating_add(1)),
            &mut File::create(&out)?,
        )?;
        if got > left {
            bail!(
                "it unpacks to more than {}, the most wpm unpacks",
                amount(most)
            );
        }
        written += got;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    Ok(())
}

/// How many entries a zip says it has, if it has the long record (zip64) that more than 65,535 take. The
/// library makes room for as many before it reads the first one, so this has to be known before it is asked.
///
/// The library looks for that record in more than one place. Only the usual place is accepted here, right before
/// its locator, so that it cannot find another one than this did.
fn claimed_entries(from: &mut File, length: u64) -> Result<u64> {
    const RECORD: usize = 56;
    const LOCATOR: usize = 20;
    // Behind these come the end record of 22 bytes and a comment of up to 64 KiB.
    let start = length.saturating_sub((RECORD + LOCATOR + 22 + (1 << 16)) as u64);
    from.seek(SeekFrom::Start(start))?;
    let mut tail = vec![];
    from.read_to_end(&mut tail)?;
    let is = |at: usize, sign: &[u8]| tail.get(at..).is_some_and(|t| t.starts_with(sign));
    let number = |at: usize| {
        let bytes = tail.get(at..at + 8)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    };
    let mut most = 0;
    for at in 0..tail.len() {
        if !is(at, b"PK\x06\x07") || !is(at + LOCATOR, b"PK\x05\x06") {
            continue;
        }
        let count = at
            .checked_sub(RECORD)
            .filter(|r| is(*r, b"PK\x06\x06") && number(at + 8) == Some(start + *r as u64))
            .and_then(|r| number(r + 32));
        let Some(count) = count else {
            bail!("its directory is not where it should be");
        };
        most = most.max(count);
    }
    from.rewind()?;
    Ok(most)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{MOST_ENTRIES, MOST_UNPACKED};
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod::{Deflated, Stored};

    fn zipped(how: zip::CompressionMethod, files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, data) in files {
            let options = SimpleFileOptions::default().compression_method(how);
            z.start_file(*name, options).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    }
    /// Where the directory of a small zip without a comment begins.
    fn directory(zip: &[u8]) -> usize {
        let at = zip.len() - 6;
        u32::from_le_bytes(zip[at..at + 4].try_into().unwrap()) as usize
    }
    /// Unpacks into a new folder, with at most this many bytes. The error, if there was one.
    fn unpack(zip: &[u8], most: u64) -> Option<String> {
        unpack_entries(zip, most, MOST_ENTRIES)
    }
    fn unpack_entries(zip: &[u8], most: u64, entries: usize) -> Option<String> {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("a.zip");
        std::fs::write(&file, zip).unwrap();
        let to = d.path().join("to");
        std::fs::create_dir(&to).unwrap();
        let r = unzip(&file, &to, 0, most, entries);
        r.err().map(|e| format!("{e:#}"))
    }
    fn refused(zip: &[u8], most: u64, words: &str) {
        let e = unpack(zip, most).expect("it was unpacked");
        assert!(e.contains(words), "{e}");
    }

    #[test]
    fn all_files_of_a_zip_together_have_a_limit() {
        let zip = zipped(Deflated, &[("a", &[0; 600]), ("b", &[0; 400])]);
        assert_eq!(unpack(&zip, 1000), None);
        refused(&zip, 999, "999 bytes");
    }

    #[test]
    fn a_zip_that_says_it_is_smaller_than_it_is_is_refused() {
        let mut zip = zipped(Deflated, &[("a", &[0; 1_000_000])]);
        let size = directory(&zip) + 24;
        zip[size..size + 4].copy_from_slice(&1u32.to_le_bytes());
        assert!(unpack(&zip, 10_000).is_some());
    }

    #[test]
    fn the_long_record_of_an_honest_zip_is_read() {
        let mut z = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for n in 0..70_000 {
            z.add_directory(n.to_string(), SimpleFileOptions::default())
                .unwrap();
        }
        z.set_comment("PK").unwrap();
        let mut file = z.finish().unwrap();
        let length = file.metadata().unwrap().len();
        assert_eq!(claimed_entries(&mut file, length).unwrap(), 70_000);
        assert_eq!(zip::ZipArchive::new(file).unwrap().len(), 70_000);
    }

    #[test]
    fn a_long_record_in_an_unusual_place_is_refused() {
        let mut zip = vec![0; 100];
        zip.extend(b"PK\x06\x07\0\0\0\0");
        zip.extend([0; 12]);
        zip.extend(b"PK\x05\x06");
        zip.extend([0; 18]);
        refused(&zip, MOST_UNPACKED, "not where it should be");
    }

    #[test]
    fn a_path_in_a_zip_has_a_limit() {
        let name = |n: usize| format!("{}/{}", "ä".repeat(100), "b".repeat(n - 101));
        let zip = |n| zipped(Stored, &[(name(n).as_str(), b"x")]);
        assert_eq!(unpack(&zip(LONGEST_PATH), MOST_UNPACKED), None);
        refused(&zip(LONGEST_PATH + 1), MOST_UNPACKED, "240 characters");
    }

    #[test]
    fn a_zip_that_claims_too_many_entries_is_not_opened() {
        // The directory is rubbish: opening it would be a different error.
        let count = MOST_ENTRIES as u64 + 1;
        let mut zip = vec![0; count as usize * 46];
        let record = zip.len() as u64;
        zip.extend(b"PK\x06\x06");
        zip.extend(44u64.to_le_bytes());
        zip.extend([45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        for n in [count, count, record, 0] {
            zip.extend(n.to_le_bytes());
        }
        zip.extend(b"PK\x06\x07\0\0\0\0");
        zip.extend(record.to_le_bytes());
        zip.extend(1u32.to_le_bytes());
        zip.extend(b"PK\x05\x06\0\0\0\0");
        zip.extend([0xff; 12]);
        zip.extend([0; 2]);
        refused(&zip, MOST_UNPACKED, "100000 entries");
    }

    #[test]
    fn folders_count_as_entries_whether_listed_or_not() {
        // Two files in four folders each that nobody lists.
        let implied = zipped(Stored, &[("a/b/c/d/1", b""), ("e/f/g/h/2", b"")]);
        // One folder is listed, and the three above it are not.
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        z.add_directory("a/b/c/d/", SimpleFileOptions::default())
            .unwrap();
        let listed = z.finish().unwrap().into_inner();
        for (zip, all) in [(implied, 10), (listed, 4)] {
            assert_eq!(unpack_entries(&zip, MOST_UNPACKED, all), None);
            let e = unpack_entries(&zip, MOST_UNPACKED, all - 1).expect("it was unpacked");
            assert!(e.contains(&format!("{} entries", all - 1)), "{e}");
        }
    }

    #[test]
    fn a_folder_is_counted_once() {
        // Some programs list the folders after the files in them.
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        for name in ["a/1", "a/2"] {
            z.start_file(name, SimpleFileOptions::default()).unwrap();
        }
        z.add_directory("a/", SimpleFileOptions::default()).unwrap();
        let zip = z.finish().unwrap().into_inner();
        assert_eq!(unpack_entries(&zip, MOST_UNPACKED, 3), None);
    }

    #[test]
    fn entries_that_share_their_data_are_refused() {
        let one = zipped(Stored, &[("0", &[7; 10_000])]);
        let (dir, end) = (directory(&one), one.len() - 22);
        let mut zip = one[..dir].to_vec();
        for name in b"01234" {
            let mut header = one[dir..end].to_vec();
            header[46] = *name;
            zip.extend(header);
        }
        let mut tail = one[end..].to_vec();
        tail[8] = 5;
        tail[10] = 5;
        tail[12..16].copy_from_slice(&(5 * (end - dir) as u32).to_le_bytes());
        zip.extend(tail);
        refused(&zip, MOST_UNPACKED, "share");
    }
}

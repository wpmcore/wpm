//! Where things are: the folder wpm keeps its own files in, and the paths a package asks for.
use anyhow::{bail, Context, Result};
use std::path::{Component, Path, PathBuf};

/// Looks a variable up. The real one asks the environment; tests bring their own.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

pub fn system_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// The variables wpm takes the user's GitHub token from, the first that is set. No package gets to see them.
pub const TOKEN_VARIABLES: [&str; 2] = ["GITHUB_TOKEN", "GH_TOKEN"];

/// The folder for the list of what is installed, the downloads and the shims.
pub fn home(env: Env) -> Result<PathBuf> {
    if let Some(h) = env("WPM_HOME") {
        return Ok(PathBuf::from(h));
    }
    if let Some(local) = env("LOCALAPPDATA") {
        return Ok(Path::new(&local).join("wpm"));
    }
    if let Some(data) = env("XDG_DATA_HOME") {
        return Ok(Path::new(&data).join("wpm"));
    }
    match env("HOME") {
        Some(h) => Ok(Path::new(&h).join(".local").join("share").join("wpm")),
        None => bail!("cannot tell where to keep wpm's files: set WPM_HOME"),
    }
}

/// Refuses text of a package that asks for the user's token: filled in, it would carry the token off.
pub fn no_token(text: &str) -> Result<()> {
    // Cut at each percent sign, every second piece is a name. The last piece has no sign after it.
    let pieces: Vec<&str> = text.split('%').collect();
    let names = pieces[..pieces.len() - 1].iter().skip(1).step_by(2);
    for name in names {
        if TOKEN_VARIABLES.iter().any(|t| t.eq_ignore_ascii_case(name)) {
            bail!("`{text}`: the variable %{name}% holds a secret, and no package gets to use it");
        }
    }
    Ok(())
}

/// Replaces `%NAME%` with the value of the variable. `%%` is a percent sign.
/// A variable that is not set is an error: a path with a hole in it leads somewhere else.
/// So is one that holds the user's token.
pub fn expand(text: &str, env: Env) -> Result<String> {
    no_token(text)?;
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let Some(end) = after.find('%') else {
            bail!("`{text}`: a % without its partner (write %% for a percent sign)")
        };
        let name = &after[..end];
        if name.is_empty() {
            out.push('%');
        } else {
            match env(name) {
                Some(v) => out.push_str(&v),
                None => bail!("`{text}`: the variable %{name}% is not set"),
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Whether this is the path of a network or a device: `\\server\share`, `\\?\` or `\\.\`, with either slash.
pub fn is_remote(text: &str) -> bool {
    // Told apart here and not by `Path`, which knows only the ways to write a path of the system it runs on.
    text.chars().take_while(|c| matches!(c, '/' | '\\')).count() > 1
}

/// A folder a package can be in: a full path on this computer, at least two folders deep, with no way back up.
/// wpm picks the folder of every package itself. This is for one that was written down: wpm 0.1.1 let packages
/// choose, and the list of what is installed is a file anyone can write to.
pub fn install_dir(text: &str) -> Result<PathBuf> {
    if is_remote(text) {
        bail!("`{text}` is the path of a network or a device");
    }
    let p = PathBuf::from(text);
    // On Windows a path is absolute with a drive; `\folder` alone is not.
    if !p.is_absolute() {
        bail!("`{text}` is not a full path");
    }
    // Both kinds of slash count everywhere, as in `inside`.
    if text.split(['/', '\\']).any(|part| part == "..") {
        bail!("`{text}` goes up with `..`");
    }
    let folders = p.components().filter(|c| matches!(c, Component::Normal(_)));
    if folders.count() < 2 {
        bail!("`{text}` is too close to the root of the drive");
    }
    Ok(p)
}

/// A settings file of a package: a full path with no way back up. It may be outside the install folder.
pub fn config_file(text: &str) -> Result<PathBuf> {
    let p = PathBuf::from(text);
    if !p.is_absolute() {
        bail!("`{text}` is not a full path");
    }
    // Both kinds of slash count everywhere, as in `inside`.
    if text.split(['/', '\\']).any(|part| part == "..") {
        bail!("`{text}` goes up with `..`");
    }
    Ok(p)
}

/// The folders of a path and its last name, whichever slash is between them.
fn parts(text: &str) -> impl Iterator<Item = &str> {
    text.split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
}

/// The path of a file from this folder; an error when it is not in it.
/// Only the text is compared. Looking for a file on a network connects to it, so what was written down as a file
/// has to pass here before anything looks for it, and what is looked for then is put together with the folder.
pub fn from_folder(folder: &Path, file: &Path) -> Result<PathBuf> {
    let (folder, file) = (folder.to_string_lossy(), file.to_string_lossy());
    if is_remote(&file) {
        bail!("`{file}` is the path of a network or a device");
    }
    let mut rest = parts(&file);
    let inside = parts(&folder).all(|f| {
        rest.next()
            .is_some_and(|p| p.to_lowercase() == f.to_lowercase())
    });
    let rest: Vec<&str> = rest.collect();
    // A drive in the middle of a path would make it a path of that drive.
    if !inside || rest.is_empty() || rest.iter().any(|p| *p == ".." || p.contains(':')) {
        bail!("`{file}` is not in {folder}");
    }
    Ok(rest.iter().collect())
}

/// Whether two paths are of the same file, going by their text: without the case, the kind of slash, and the
/// dots and spaces at the end of a name, which Windows drops.
pub fn same_file(a: &str, b: &str) -> bool {
    let plain = |text| {
        let names = parts(text).map(|p| p.trim_end_matches(['.', ' ']).to_lowercase());
        names.collect::<Vec<_>>()
    };
    plain(a) == plain(b)
}

/// Where a package says one of its settings files is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settings {
    /// In the package's own folder, by its path from there.
    Beside(PathBuf),
    /// Anywhere, by a full path.
    Full(PathBuf),
}

/// An entry of `config.files`, with its variables filled in.
pub fn settings(text: &str) -> Result<Settings> {
    if Path::new(text).is_absolute() {
        let full = config_file(text);
        return Ok(Settings::Full(full.with_context(|| {
            format!("`{text}` is a full path, and cannot be used")
        })?));
    }
    beside(text).map(Settings::Beside).with_context(|| {
        format!("`{text}` is not a full path, so it has to name a file inside the package's folder")
    })
}

/// The path of a file in the package's folder, written in one way only: files are told apart by their paths.
fn beside(text: &str) -> Result<PathBuf> {
    inside(text)?;
    let parts: Vec<&str> = parts(text).collect();
    if parts.is_empty() {
        bail!("it names no file");
    }
    for part in &parts {
        // Windows would take these for another file than the one that is written there, or for none.
        if part.ends_with(['.', ' ']) || is_device(&part.to_lowercase()) {
            bail!("`{part}` ends in a dot or a space, or is a device of Windows such as `nul`");
        }
    }
    Ok(parts.iter().collect())
}

/// A path inside a package: relative, and staying inside.
pub fn inside(text: &str) -> Result<&Path> {
    // Both kinds of slash count everywhere: the file is written on one system and may be checked on another.
    let ok = !text.is_empty()
        && !text.contains(':')
        && !text.starts_with(['/', '\\'])
        && text.split(['/', '\\']).all(|part| part != "..");
    if !ok {
        bail!("`{text}` must be a path inside the package");
    }
    Ok(Path::new(text))
}

/// Whether this can be the name of a command file in wpm's `bin` folder, with its `.cmd` or without. Such a name
/// is one part of a path and leads nowhere else, so that a file of this name can be written and deleted there.
pub fn is_shim(name: &str) -> bool {
    let stem = name.strip_suffix(".cmd").unwrap_or(name);
    (1..=64).contains(&stem.len())
        && stem
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        && !stem.starts_with(['.', '-'])
        && !stem.contains("..")
        && !is_device(stem)
}

/// Whether Windows takes this name, in lower case, for a device and not for a file or a folder.
pub fn is_device(name: &str) -> bool {
    // To Windows `nul.txt` is `nul` too.
    let first = name.split('.').next().unwrap_or(name);
    let port = ["com", "lpt"]
        .iter()
        .filter_map(|p| first.strip_prefix(p))
        .any(|n| matches!(n.as_bytes(), [b'1'..=b'9']));
    port || ["con", "prn", "aux", "nul"].contains(&first)
}

/// The command a program of a package gets: its name in lower case, without the folders and the ending.
pub fn command(program: &str) -> Result<String> {
    let file = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let stem = Path::new(file).file_stem().unwrap_or_default();
    let name = stem.to_string_lossy().to_lowercase();
    if !is_shim(&name) {
        bail!("`{program}` cannot get a command: without its ending, the name must be 1 to 64 letters (a to z), digits, `.`, `-` or `_`, not begin with `.` or `-`, not hold `..`, and not be a device of Windows such as `nul`");
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_a_command_file_is_short_and_plain() {
        let long = "a".repeat(64);
        for good in [
            "tool",
            "7z",
            "_x",
            "a.b-c_d",
            "x.cmd.cmd",
            "console",
            "com10",
            "nul-x",
            &long,
        ] {
            assert!(is_shim(good), "{good}");
            assert!(is_shim(&format!("{good}.cmd")), "{good}.cmd");
        }
        let too_long = "a".repeat(65);
        for bad in [
            "",
            ".",
            "..",
            ".x",
            "-x",
            "a..b",
            "../x",
            "a/b",
            r"a\b",
            r"..\..\x",
            "/x",
            "c:x",
            "x:stream",
            "Tool",
            "my tool",
            "größe",
            "a%b",
            "a&b",
            "a^b",
            "a\"b",
            "a\nb",
            "a\u{202e}",
            "con",
            "prn",
            "aux",
            "nul",
            "com1",
            "com9",
            "lpt1",
            "lpt9",
            "nul.txt",
            "con.a.b",
            &too_long,
        ] {
            assert!(!is_shim(bad), "{bad}");
            assert!(!is_shim(&format!("{bad}.cmd")), "{bad}.cmd");
        }
    }

    fn env(name: &str) -> Option<String> {
        match name {
            "LOCALAPPDATA" => Some(r"C:\Users\ada\AppData\Local".into()),
            "HOME" => Some("/home/ada".into()),
            _ => None,
        }
    }

    #[test]
    fn variables_are_filled_in() {
        assert_eq!(
            expand(r"%LOCALAPPDATA%\Programs\Sample", &env).unwrap(),
            r"C:\Users\ada\AppData\Local\Programs\Sample"
        );
        assert_eq!(
            expand("100%% of %HOME%", &env).unwrap(),
            "100% of /home/ada"
        );
        assert_eq!(expand("plain", &env).unwrap(), "plain");
    }

    #[test]
    fn a_hole_in_a_path_is_an_error() {
        assert!(expand(r"%NOPE%\x", &env).is_err());
        assert!(expand("50% done", &env).is_err());
    }

    #[test]
    fn a_token_is_not_filled_in() {
        // As Windows does it: the name is found however it is written.
        let env = |n: &str| {
            let n = n.to_uppercase();
            TOKEN_VARIABLES
                .contains(&n.as_str())
                .then(|| "ghp_madeUp".to_string())
        };
        for name in ["GITHUB_TOKEN", "GH_TOKEN", "github_token", "Gh_Token"] {
            let Err(e) = expand(&format!("tool.exe %{name}%"), &env) else {
                panic!("%{name}% was filled in")
            };
            let e = format!("{e:#}");
            assert!(e.contains(name) && !e.contains("ghp_madeUp"), "{e}");
        }
    }

    #[test]
    fn wpm_home_wins() {
        let e = |n: &str| {
            (n == "WPM_HOME")
                .then(|| "/tmp/w".to_string())
                .or_else(|| env(n))
        };
        assert_eq!(home(&e).unwrap(), PathBuf::from("/tmp/w"));
        assert!(home(&|_| None).is_err());
    }

    #[test]
    fn install_folders_are_deep_and_full() {
        #[cfg(windows)]
        let (good, root, shallow) = (r"C:\Users\ada\Sample", r"C:\", r"C:\Windows");
        #[cfg(not(windows))]
        let (good, root, shallow) = ("/home/ada/sample", "/", "/usr");
        assert!(install_dir(good).is_ok());
        assert!(install_dir(root).is_err());
        assert!(install_dir(shallow).is_err());
        assert!(install_dir("relative/folder").is_err());
        assert!(install_dir(&format!("{good}/../../x")).is_err());
    }

    #[test]
    fn a_stored_folder_written_in_a_roundabout_way_is_refused() {
        #[cfg(windows)]
        let good = r"C:\Program Files";
        #[cfg(not(windows))]
        let good = "/opt/Program Files";
        assert!(install_dir(&format!("{good}/Sample")).is_ok());
        let mut odd = vec![
            format!("{good}/../Windows/x"),
            format!("{good}/x/../y"),
            format!("{good}\\x\\..\\..\\y"),
        ];
        // `\\server\share`, `\\?\` and `\\.\`, with every mix of slashes.
        for start in [r"\\", "//", r"\/", r"/\"] {
            for rest in ["server/share/Sample", "localhost/C$/Program Files/x"] {
                odd.push(format!("{start}{rest}"));
            }
            for device in ["?", "."] {
                odd.push(format!("{start}{device}\\{good}\\Sample"));
                odd.push(format!("{start}{device}\\UNC\\server\\share\\Sample"));
            }
        }
        for half in [
            r"C:foo",
            r"C:Program Files\x",
            r"\Program Files\x",
            r"\??\C:\Program Files\x",
        ] {
            odd.push(half.to_string());
        }
        for path in odd {
            assert!(install_dir(&path).is_err(), "{path}");
        }
    }

    #[test]
    fn a_path_on_a_network_is_refused_by_its_text_alone() {
        let folder = Path::new(r"C:\Users\ada\wpm\apps\pad");
        // None of these is there, nor is the folder: an answer that came from the disk would be another one.
        for bad in [
            r"\\server\share\x",
            "//server/share/x",
            r"\/server\share\x",
            r"\\?\UNC\server\share\x",
            r"\\?\C:\Users\ada\wpm\apps\pad\x",
            r"\\.\C:\Users\ada\wpm\apps\pad\x",
            r"\\C:\Users\ada\wpm\apps\pad\x",
        ] {
            let e = from_folder(folder, Path::new(bad)).expect_err(bad);
            assert!(e.to_string().contains("network"), "{e}");
        }
        // Nor does one get out of the folder, whatever is put after it.
        for bad in [
            r"C:\Users\ada\wpm\apps\padding\x",
            r"C:\Users\ada\wpm\apps\pad\..\x",
            r"C:\Users\ada\wpm\apps\pad\D:\x",
            r"C:\Users\ada\wpm\apps\pad",
            r"C:\x",
            "x",
            "",
        ] {
            assert!(from_folder(folder, Path::new(bad)).is_err(), "{bad}");
        }
        for good in [
            r"C:\Users\ada\wpm\apps\pad\data\x",
            r"c:/users/ADA/wpm//apps/./pad/data\x",
        ] {
            let rest = from_folder(folder, Path::new(good)).unwrap();
            assert_eq!(rest, ["data", "x"].iter().collect::<PathBuf>());
        }
    }

    #[test]
    fn a_settings_file_beside_the_program_is_written_in_one_way() {
        let place = |parts: &[&str]| Settings::Beside(parts.iter().collect());
        assert_eq!(settings("config.toml").unwrap(), place(&["config.toml"]));
        for same in ["data/a.toml", r"data\a.toml", r".\data//.\a.toml"] {
            assert_eq!(
                settings(same).unwrap(),
                place(&["data", "a.toml"]),
                "{same}"
            );
        }
        assert!(settings(".config/..a").is_ok());
        for bad in [
            "",
            ".",
            "./",
            "nul",
            "data/Con.toml",
            "a./b",
            "a /b",
            "b.",
            "a/../b",
            "C:b",
            "a:b",
        ] {
            let e = format!("{:#}", settings(bad).unwrap_err());
            assert!(e.contains("is not a full path"), "{bad}: {e}");
        }
    }

    #[test]
    fn settings_files_are_full_paths_that_do_not_go_up() {
        #[cfg(windows)]
        let good = r"C:\Users\ada\Sample\config.toml";
        #[cfg(not(windows))]
        let good = "/home/ada/sample/config.toml";
        assert_eq!(config_file(good).unwrap(), PathBuf::from(good));
        assert_eq!(settings(good).unwrap(), Settings::Full(good.into()));
        let e = format!("{:#}", settings(&format!("{good}/../x")).unwrap_err());
        assert!(e.contains("is a full path"), "{e}");
        assert!(config_file("").is_err());
        assert!(config_file("config.toml").is_err());
        assert!(config_file(&format!("{good}/../x")).is_err());
        assert!(config_file(&format!(r"{good}\..\x")).is_err());
        // A drive without a folder, and a folder without a drive, both depend on where wpm is run.
        #[cfg(windows)]
        for half in [r"C:config.toml", r"\Users\ada\config.toml", "/config.toml"] {
            assert!(config_file(half).is_err(), "{half}");
        }
    }

    #[test]
    fn paths_inside_stay_inside() {
        assert!(inside("sample.exe").is_ok());
        assert!(inside("bin/tool.exe").is_ok());
        assert!(inside("../tool.exe").is_err());
        assert!(inside(r"bin\..\..\tool.exe").is_err());
        assert!(inside(r"\tool.exe").is_err());
        assert!(inside("/tool.exe").is_err());
        assert!(inside(r"C:\tool.exe").is_err());
        assert!(inside("").is_err());
    }
}

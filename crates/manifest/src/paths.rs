//! Where things are: the folder wpm keeps its own files in, and the paths a package asks for.
use anyhow::{anyhow, bail, Result};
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

/// A folder a package can be in: a full path, at least two folders deep, with no way back up.
/// This is for folders that were written down. 0.1.1 put packages into any such folder, and those can still be
/// removed and updated; where a new one goes is up to `new_install_dir`.
pub fn install_dir(text: &str) -> Result<PathBuf> {
    let p = PathBuf::from(text);
    // On Windows a path is absolute with a drive; `\folder` alone is not.
    if !p.is_absolute() {
        bail!("`{text}` is not a full path");
    }
    let mut depth = 0;
    for c in p.components() {
        match c {
            Component::Normal(_) => depth += 1,
            Component::ParentDir => bail!("`{text}` goes up with `..`"),
            _ => {}
        }
    }
    if depth < 2 {
        bail!("`{text}` is too close to the root of the drive");
    }
    Ok(p)
}

/// The places packages are installed in, each into a folder of its own below one of them.
fn places(env: Env) -> Vec<PathBuf> {
    let programs = |data: String| Path::new(&data).join("Programs");
    let local = env("LOCALAPPDATA").map(programs);
    let all = env("ProgramFiles").map(PathBuf::from);
    let found: Vec<PathBuf> = local.into_iter().chain(all).collect();
    if !found.is_empty() {
        return found;
    }
    // Not on Windows: beside the folder `home` picks there.
    let data = env("XDG_DATA_HOME").or_else(|| Some(env("HOME")? + "/.local/share"));
    data.map(programs).into_iter().collect()
}

/// The names in a path. Both kinds of slash count everywhere, and `.` is no name.
fn names(path: &str) -> Vec<&str> {
    let names = path.split(['/', '\\']);
    names.filter(|n| !n.is_empty() && *n != ".").collect()
}

/// The folder a package is newly installed into: below one of the places for packages, and apart from `home`,
/// wpm's own folder. What is allowed is listed, as a list of what is forbidden would never be complete.
pub fn new_install_dir(text: &str, home: &Path, env: Env) -> Result<PathBuf> {
    // Told apart here and not by `Path`, which knows only the ways to write a path of the system it runs on.
    let slashes = text.chars().take_while(|c| matches!(c, '/' | '\\'));
    if slashes.count() > 1 {
        return Err(refused(text, "is the path of a network or a device", env));
    }
    if let Err(e) = install_dir(text) {
        return Err(refused(text, &format!("cannot be used: {e}"), env));
    }
    let parts = names(text);
    for (i, name) in parts.iter().enumerate() {
        let drive = cfg!(windows) && i == 0;
        // Windows drops dots and spaces at the end of a name and reads `name:x` as a part of the file `name`:
        // each is another way to write a folder that the comparison would not see.
        if name.ends_with(['.', ' ']) || (name.contains(':') && !drive) {
            let why = format!(
                "has the part `{name}`, which goes up or is read by Windows as another name"
            );
            return Err(refused(text, &why, env));
        }
    }
    let lower = |path: &str| -> Vec<String> {
        let parts = names(path).into_iter();
        parts.map(str::to_lowercase).collect()
    };
    let folder = lower(text);
    let below = |place: &PathBuf| {
        let place = lower(&place.to_string_lossy());
        folder.len() > place.len() && folder.starts_with(&place)
    };
    if !places(env).iter().any(below) {
        return Err(refused(text, "is not inside a place for packages", env));
    }
    // `.` leaves no name to compare. Which folder that is, only the disk can tell.
    let home = lower(&home.to_string_lossy());
    if !home.is_empty() && (folder.starts_with(&home) || home.starts_with(&folder)) {
        return Err(refused(text, WPMS_OWN, env));
    }
    let start = if cfg!(windows) { "" } else { "/" };
    Ok(PathBuf::from(
        start.to_string() + &parts.join(std::path::MAIN_SEPARATOR_STR),
    ))
}

/// Why a package does not get a folder that is wpm's, is in it or holds it.
pub const WPMS_OWN: &str = "is wpm's own folder, or is in it, or holds it";

/// The error about a folder a package does not get. It says which ones it can have.
pub fn refused(folder: &str, why: &str, env: Env) -> anyhow::Error {
    let places: Vec<String> = places(env)
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    if places.is_empty() {
        return anyhow!("`{folder}` {why}. There is no place for packages: neither LOCALAPPDATA nor ProgramFiles is set");
    }
    anyhow!(
        "`{folder}` {why}. A package can be installed into a folder inside {}",
        places.join(" or ")
    )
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
    const DEVICES: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = name.strip_suffix(".cmd").unwrap_or(name);
    // To Windows `nul.txt` is `nul` too.
    let first = stem.split('.').next().unwrap_or(stem);
    let port = ["com", "lpt"]
        .iter()
        .filter_map(|p| first.strip_prefix(p))
        .any(|n| matches!(n.as_bytes(), [b'1'..=b'9']));
    (1..=64).contains(&stem.len())
        && stem
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
        && !stem.starts_with(['.', '-'])
        && !stem.contains("..")
        && !DEVICES.contains(&first)
        && !port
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

    /// The two places on a made-up computer, and wpm's own folder beside them.
    #[cfg(windows)]
    const PLACES: [&str; 3] = [
        r"C:\Users\ada\AppData\Local",
        r"C:\Program Files",
        r"C:\Users\ada\AppData\Local\wpm",
    ];
    #[cfg(not(windows))]
    const PLACES: [&str; 3] = [
        "/home/ada/Local",
        "/opt/Program Files",
        "/home/ada/Local/wpm",
    ];

    fn new_dir(text: &str, home: &str) -> Result<PathBuf> {
        let env = |n: &str| match n {
            "LOCALAPPDATA" => Some(PLACES[0].to_string()),
            "ProgramFiles" => Some(PLACES[1].to_string()),
            // Set on Windows too by some programs. It is no place there.
            "XDG_DATA_HOME" => Some(PLACES[0].to_string() + "/xdg"),
            _ => None,
        };
        new_install_dir(text, Path::new(home), &env)
    }

    /// Each of these is refused, and the error names it and the two places.
    fn all_refused(folders: &[String]) {
        for folder in folders {
            let e = match new_dir(folder, PLACES[2]) {
                Ok(p) => panic!("`{folder}` was accepted as {}", p.display()),
                Err(e) => format!("{e:#}"),
            };
            let programs = Path::new(PLACES[0]).join("Programs");
            for part in [folder, &*programs.to_string_lossy(), PLACES[1]] {
                assert!(e.contains(part), "{part} is not in: {e}");
            }
        }
    }

    #[test]
    fn a_new_folder_is_inside_one_of_the_two_places() {
        let [local, files, _] = PLACES;
        for good in [
            format!("{local}/Programs/Sample"),
            format!("{local}/Programs/ada/sample"),
            format!("{files}/Sample"),
        ] {
            let p = new_dir(&good, PLACES[2]).unwrap();
            assert_eq!(p, PathBuf::from(&good));
        }
        all_refused(&[
            format!("{local}/Sample"),
            format!("{local}/ProgramsX/Sample"),
            format!("{local}/Microsoft/Windows/Start Menu/Programs/Startup"),
            format!("{local}/xdg/Programs/Sample"),
            format!("{files} (x86)/Sample"),
            format!("{files}X/Sample"),
        ]);
    }

    #[test]
    fn a_place_itself_is_not_a_folder_for_one_package() {
        let [local, files, _] = PLACES;
        let mut same = vec![];
        for place in [format!("{local}/Programs"), files.to_string()] {
            // Windows drops dots and spaces at the end of a name.
            for end in ["", "/", "/.", "/./", "/ ", "/...", "/. ."] {
                same.push(format!("{place}{end}"));
            }
        }
        all_refused(&same);
    }

    #[test]
    fn case_slashes_and_dots_do_not_make_another_folder() {
        let [local, files, _] = PLACES;
        let deep = PathBuf::from(format!("{local}/PROGRAMS/Sample"));
        for text in [
            format!("{local}/PROGRAMS/Sample"),
            format!("{local}//PROGRAMS/./Sample/"),
            format!("{local}\\PROGRAMS\\Sample"),
            format!("{local}/PROGRAMS\\.\\Sample\\"),
        ] {
            assert_eq!(new_dir(&text, PLACES[2]).unwrap(), deep, "{text}");
        }
        new_dir(&format!("{}/x", files.to_uppercase()), PLACES[2]).unwrap();
        new_dir(&format!("{}/x", files.to_lowercase()), PLACES[2]).unwrap();
    }

    #[test]
    fn a_folder_written_in_a_roundabout_way_is_refused() {
        let [local, files, _] = PLACES;
        let mut odd = vec![
            format!("{files}/../Windows/x"),
            format!("{files}/x/../y"),
            format!("{files}\\x\\..\\..\\y"),
            format!("{local}/Programs/x:stream"),
            format!("{local}/Programs/x./y"),
            format!("{local}/Programs/x /y"),
            "Programs/Sample".to_string(),
        ];
        // `\\server\share`, `\\?\` and `\\.\`, with every mix of slashes.
        for start in [r"\\", "//", r"\/", r"/\"] {
            for rest in ["server/share/Sample", "localhost/C$/Program Files/x"] {
                odd.push(format!("{start}{rest}"));
            }
            for device in ["?", "."] {
                odd.push(format!("{start}{device}\\{files}\\Sample"));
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
        all_refused(&odd);
    }

    #[test]
    fn a_package_stays_out_of_the_folder_of_wpm_itself() {
        let home = format!("{}/Programs/ada/wpm", PLACES[0]);
        for (folder, fine) in [
            ("ada/wpm", false),
            ("ADA\\Wpm", false),
            ("ada/wpm/bin", false),
            ("ada/wpm/stage/x", false),
            // It would hold wpm's folder.
            ("ada", false),
            ("ada/./", false),
            ("ada/wpm2", true),
            ("ada/other", true),
            ("wpm", true),
        ] {
            let r = new_dir(&format!("{}/Programs/{folder}", PLACES[0]), &home);
            assert_eq!(r.is_ok(), fine, "{folder}: {r:?}");
            if let Err(e) = r {
                assert!(format!("{e:#}").contains("wpm's own"), "{e:#}");
            }
        }
    }

    #[test]
    fn a_folder_of_wpm_without_a_name_forbids_nothing() {
        let folder = format!("{}/Programs/Sample", PLACES[0]);
        assert!(new_dir(&folder, ".").is_ok());
    }

    #[test]
    fn where_windows_has_no_places_the_data_folder_has_one() {
        #[cfg(windows)]
        let (data, user) = (r"C:\data", r"C:\ada");
        #[cfg(not(windows))]
        let (data, user) = ("/data", "/home/ada");
        let dir = |text: String, set: &[(&str, &str)]| {
            let env = |n: &str| set.iter().find(|s| s.0 == n).map(|s| s.1.to_string());
            new_install_dir(&text, Path::new("/elsewhere"), &env)
        };
        let (xdg, home) = (("XDG_DATA_HOME", data), ("HOME", user));
        assert!(dir(format!("{data}/Programs/x"), &[xdg, home]).is_ok());
        assert!(dir(format!("{data}/x"), &[xdg, home]).is_err());
        assert!(dir(format!("{user}/.local/share/Programs/x"), &[xdg, home]).is_err());
        assert!(dir(format!("{user}/.local/share/Programs/x"), &[home]).is_ok());
        assert!(dir(format!("{user}/.local/share/x"), &[home]).is_err());
        assert!(dir(format!("{user}/x/y"), &[]).is_err());
    }

    #[test]
    fn settings_files_are_full_paths_that_do_not_go_up() {
        #[cfg(windows)]
        let good = r"C:\Users\ada\Sample\config.toml";
        #[cfg(not(windows))]
        let good = "/home/ada/sample/config.toml";
        assert_eq!(config_file(good).unwrap(), PathBuf::from(good));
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

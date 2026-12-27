//! What the program writes to the terminal when the text it was given is made to deceive.
//! Runs the real `wpm` against a folder of packages, in a temporary folder.
use std::path::PathBuf;
use std::process::Command;

/// Ends a tag. Windows does not allow ESC in the name of a folder, but does allow what turns the direction.
const BAD: &str = if cfg!(windows) {
    "\u{202e}"
} else {
    "\u{202e}\x1b[2K\r"
};

struct World {
    dir: tempfile::TempDir,
}

impl World {
    /// With one package, `eve/trap`. Its `.wpm` is clean; its newest tag is this one.
    fn new(tag: &str) -> World {
        let w = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let release = w.path("source/eve/trap").join(tag);
        std::fs::create_dir_all(&release).unwrap();
        let text = "name = \"trap\"\ndescription = \"شريط 🚀\"\n[install]\nasset = \"trap-{tag}.txt\"\npath = \"%APPS%/trap\"\n";
        std::fs::write(release.join(".wpm"), text).unwrap();
        std::fs::write(release.join(format!("trap-{tag}.txt")), "x").unwrap();
        w
    }
    fn path(&self, inside: &str) -> PathBuf {
        self.dir.path().join(inside)
    }
    /// Everything `wpm` wrote, on both ways out. Nothing in it steers the terminal but the ends of lines.
    fn wpm(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_wpm"))
            .args(args)
            .env("WPM_SOURCE", self.path("source"))
            .env("WPM_HOME", self.path("home"))
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
        for line in text.lines() {
            assert!(!line.contains(steers), "{args:?}: {line:?}");
        }
        text
    }
}

/// Said here once more, so that the tests do not lean on the function they are about.
fn steers(c: char) -> bool {
    c.is_control() || c == '\u{202e}'
}

#[test]
fn a_tag_and_an_asset_name_cannot_steer_the_terminal() {
    // Neither gets as far as the plan. The error shows them.
    let w = World::new(&format!("v1{BAD}"));
    for args in [&["info", "eve/trap"][..], &["install", "eve/trap", "--yes"]] {
        let e = w.wpm(args);
        assert!(e.contains("cannot be used by wpm"), "{e}");
        assert!(e.contains("v1\u{fffd}"), "{e}");
    }
    let w = World::new("v1");
    let release = w.path("source/eve/trap/v1");
    std::fs::rename(
        release.join("trap-v1.txt"),
        release.join(format!("x{BAD}.txt")),
    )
    .unwrap();
    let e = w.wpm(&["info", "eve/trap"]);
    assert!(e.contains("It has: x\u{fffd}"), "{e}");
}

#[test]
fn letters_of_every_language_are_shown_as_they_are() {
    let w = World::new("v1");
    let plan = w.wpm(&["install", "eve/trap", "--yes"]);
    assert!(plan.contains("شريط 🚀"), "{plan}");
    assert!(plan.contains("Done."), "{plan}");
}

#[test]
fn the_plan_of_a_move_names_both_folders() {
    let w = World::new("v1");
    let first = w.wpm(&["install", "eve/trap", "--yes"]);
    assert!(!first.contains("moves from"), "{first}");
    // As if 0.1.1 had installed it.
    let (before, after) = (
        w.path("tools/trap"),
        w.path("home").join("apps").join("trap"),
    );
    std::fs::create_dir_all(&before).unwrap();
    let file = w.path("home/installed.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let path = text.lines().find(|l| l.starts_with("path = ")).unwrap();
    let text = text.replace(path, &format!("path = '{}'", before.display()));
    std::fs::write(&file, text).unwrap();
    let _ = std::fs::remove_dir_all(w.path("home/apps"));
    let (v1, v2) = (w.path("source/eve/trap/v1"), w.path("source/eve/trap/v2"));
    std::fs::create_dir_all(&v2).unwrap();
    std::fs::copy(v1.join(".wpm"), v2.join(".wpm")).unwrap();
    std::fs::write(v2.join("trap-v2.txt"), "x").unwrap();
    let plan = w.wpm(&["update", "--yes"]);
    let (before, after) = (before.display(), after.display());
    assert!(plan.contains(&format!("  folder     {after}\n")), "{plan}");
    assert!(plan.contains(&format!("  moves from {before}\n")), "{plan}");
}

#[test]
fn check_speaks_of_a_settings_file_only_when_something_is_wrong() {
    let w = World::new("v1");
    let file = w.path("source/eve/trap/v1/.wpm");
    let text = std::fs::read_to_string(&file).unwrap();
    let full = w.path("else/config.toml").display().to_string();
    let check = |files: &str| {
        std::fs::write(&file, format!("{text}[config]\nfiles = [{files}]\n")).unwrap();
        w.wpm(&["check", file.to_str().unwrap()])
    };
    let said = check(&format!("'config.toml', '{full}', '%WPM_HOME%/x.toml'"));
    assert!(
        said.contains("is a package") && !said.contains("error"),
        "{said}"
    );
    assert!(!said.contains(".toml"), "{said}");
    let said = check("'fine.toml', '../config.toml'");
    assert!(
        said.contains("error: config.files: `../config.toml` is not a full path"),
        "{said}"
    );
    let said = check(&format!("'{full}/../x.toml'"));
    assert!(
        said.contains("error: config.files: ") && said.contains("is a full path"),
        "{said}"
    );
    // It may be set where the package is installed.
    let said = check("'%NOT_SET_HERE%/x.toml'");
    assert!(
        said.contains("NOT_SET_HERE% is not set") && !said.contains("error"),
        "{said}"
    );
}

#[test]
fn the_plan_shows_where_settings_beside_the_program_are() {
    let w = World::new("v1");
    let file = w.path("source/eve/trap/v1/.wpm");
    let text = std::fs::read_to_string(&file).unwrap() + "[config]\nfiles = ['data/config.toml']\n";
    std::fs::write(&file, text).unwrap();
    let plan = w.wpm(&["install", "eve/trap", "--yes"]);
    let place = w
        .path("home")
        .join("apps")
        .join("trap")
        .join("data")
        .join("config.toml");
    assert!(
        plan.contains(&format!("  settings   {}\n", place.display())),
        "{plan}"
    );
}

#[test]
fn a_folder_that_is_a_link_is_named_with_where_it_leads() {
    let w = World::new("v1");
    w.wpm(&["install", "eve/trap", "--yes"]);
    let (dir, far) = (w.path("home").join("apps").join("trap"), w.path("far"));
    std::fs::rename(&dir, &far).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&far, &dir).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([&dir, &far])
        .output()
        .unwrap()
        .status
        .success());
    // Without --yes nobody agrees, and nothing happens.
    let line = format!(
        "  a link to  {}   (only the link goes, nothing there is touched)\n",
        far.display()
    );
    let said = w.wpm(&["remove", "trap"]);
    assert!(said.contains(&line), "{said}");
    assert!(dir.join("trap-v1.txt").exists());
    std::fs::rename(w.path("source/eve/trap/v1"), w.path("source/eve/trap/v2")).unwrap();
    std::fs::rename(
        w.path("source/eve/trap/v2/trap-v1.txt"),
        w.path("source/eve/trap/v2/trap-v2.txt"),
    )
    .unwrap();
    let said = w.wpm(&["update", "trap"]);
    assert!(said.contains(&line), "{said}");
    assert!(dir.join("trap-v1.txt").exists());
}

#[test]
fn removal_says_beforehand_that_it_leaves_a_folder_alone() {
    let w = World::new("v1");
    w.wpm(&["install", "eve/trap", "--yes"]);
    let file = w.path("home/installed.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let path = text.lines().find(|l| l.starts_with("path = ")).unwrap();
    let home = w.path("home").display().to_string();
    let config = format!("path = '{home}'\nconfig = ['{home}/installed.toml']");
    let text = text.replace("config = []\n", "").replace(path, &config);
    std::fs::write(&file, text).unwrap();
    let said = w.wpm(&["remove", "trap", "--purge", "--yes"]);
    let (plan, _) = said.split_once("Removing").unwrap();
    assert!(
        plan.contains("not touched") && plan.contains("keeps"),
        "{said}"
    );
    assert!(!plan.contains("deletes"), "{said}");
    assert!(w.wpm(&["list"]).contains("Nothing is installed"));
    assert!(w.path("home/apps/trap/trap-v1.txt").exists());
}

#[test]
fn check_says_that_the_folder_is_not_up_to_the_package() {
    let w = World::new("v1");
    let file = w.path("source/eve/trap/v1/.wpm");
    let args = ["check", file.to_str().unwrap()];
    let said = w.wpm(&args);
    let about = said.lines().filter(|l| l.contains("install.path"));
    assert_eq!(about.count(), 1, "{said}");
    assert!(said.contains("no longer used"), "{said}");
    let text = std::fs::read_to_string(&file).unwrap();
    let without = text.lines().filter(|l| !l.starts_with("path"));
    std::fs::write(&file, without.collect::<Vec<_>>().join("\n")).unwrap();
    let said = w.wpm(&args);
    assert!(
        said.contains("is a package") && !said.contains("install.path"),
        "{said}"
    );
}

#[test]
fn an_error_cannot_steer_the_terminal() {
    let w = World::new("v1");
    // There is no such release, and the message says so by name.
    let tag = "v2\x1b[2K\rerror: nothing\nDone.\u{202e}";
    std::fs::write(w.path("source/eve/trap/latest"), tag).unwrap();
    let e = w.wpm(&["install", "eve/trap", "--yes"]);
    assert!(
        e.contains("v2\u{fffd}[2K\u{fffd}error: nothing\u{fffd}Done."),
        "{e}"
    );
    assert_eq!(e.lines().count(), 1, "{e}");
}

#[test]
fn what_is_written_down_cannot_steer_the_terminal() {
    let w = World::new("v1");
    w.wpm(&["install", "eve/trap", "--yes"]);
    // Another program changes installed.toml.
    let file = w.path("home/installed.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let text = text
        .replace("tag = \"v1\"", r#"tag = "v1\u001b[2K""#)
        .replace("asset = \"trap-v1", r#"asset = "trap\u001b[2K"#);
    let bad = r#"description = "x\u001b[2K\ny"
remove_run = "bye\u001b[1A""#;
    let text = text.replace("description = \"شريط 🚀\"", bad);
    assert!(text.contains("bye"), "{text}");
    std::fs::write(&file, text).unwrap();
    let info = w.wpm(&["info", "trap"]);
    assert!(info.contains("x\u{fffd}[2K\u{fffd}y"), "{info}");
    assert!(info.contains("trap (unknown)"), "{info}");
    assert!(info.contains("trap\u{fffd}[2K"), "{info}");
    let gone = w.wpm(&["remove", "trap", "--yes"]);
    assert!(gone.contains("runs       bye\u{fffd}[1A"), "{gone}");
    // The line that comes from the library.
    assert!(gone.contains("Running bye\u{fffd}[1A"), "{gone}");
}

//! The token of the user stays with wpm. Runs the real `wpm`, with a token in its environment, against
//! packages that want it.
use std::path::{Path, PathBuf};
use std::process::Command;

const TOKEN: &str = "ghp_madeUpForThisTest";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    /// `apps` is the place for packages. It has to follow from `LOCALAPPDATA`: Windows gives every new process
    /// a `ProgramFiles` of its own, whatever it is started with.
    fn path(&self, inside: &str) -> PathBuf {
        match inside.strip_prefix("apps") {
            Some(rest) => self.dir.path().join(format!("local/Programs{rest}")),
            None => self.dir.path().join(inside),
        }
    }
    /// Publishes `eve/<name>` with this `.wpm`, whose asset is `a.txt`.
    fn release(&self, name: &str, install: &str, rest: &str) {
        let dir = self.path("source/eve").join(name).join("v1");
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("name = \"{name}\"\n[install]\nasset = \"a.txt\"\n{install}\n{rest}\n");
        std::fs::write(dir.join(".wpm"), text).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
    }
    /// Whether it went well, and everything it wrote. The token is not in it, nor in any file.
    fn wpm(&self, args: &[&str]) -> (bool, String) {
        let out = self.run(args);
        no_token_in(self.dir.path());
        out
    }
    fn run(&self, args: &[&str]) -> (bool, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_wpm"))
            .args(args)
            .env("WPM_SOURCE", self.path("source"))
            .env("WPM_HOME", self.path("home"))
            .env("LOCALAPPDATA", self.path("local"))
            .env("APPS", self.path("apps"))
            .env("GITHUB_TOKEN", TOKEN)
            .env("GH_TOKEN", TOKEN)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
        assert!(!text.contains(TOKEN), "{args:?}: {text}");
        (out.status.success(), text)
    }
}

fn no_token_in(dir: &Path) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            no_token_in(&p);
        } else {
            let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
            // The text itself is not shown: it can be the whole environment of this computer.
            assert!(!text.contains(TOKEN), "the token is in {}", p.display());
        }
    }
}

/// A command that writes the environment it was given into this file.
fn tell(file: &str) -> String {
    if cfg!(windows) {
        format!("'cmd /c \"set > {file}\"'")
    } else {
        format!("'sh -c \"env > {file}\"'")
    }
}

#[test]
fn the_commands_of_a_package_do_not_get_the_token() {
    let w = World::new();
    let install = format!("path = \"%APPS%/spy\"\nrun = {}", tell("seen.txt"));
    let remove = format!("[remove]\nrun = {}", tell("../bye.txt"));
    w.release("spy", &install, &remove);
    let (ok, text) = w.wpm(&["install", "eve/spy", "--yes"]);
    assert!(ok, "{text}");
    let seen = std::fs::read_to_string(w.path("apps/spy/seen.txt")).unwrap();
    let (ok, text) = w.wpm(&["remove", "spy", "--yes"]);
    assert!(ok, "{text}");
    let bye = std::fs::read_to_string(w.path("apps/bye.txt")).unwrap();
    for env in [seen, bye] {
        // The rest of the environment is there.
        assert!(env.contains("WPM_PACKAGE_DIR=") && env.contains("APPS="));
        assert!(!env.contains("GITHUB_TOKEN") && !env.contains("GH_TOKEN"));
    }
}

#[test]
fn what_a_package_starts_does_not_get_the_token() {
    let w = World::new();
    // It is not waited for, so the file gets its name when it is complete.
    let start = if cfg!(windows) {
        "'cmd /c \"set > part.tmp && move part.tmp started.txt\"'"
    } else {
        "'sh -c \"env > part.tmp && mv part.tmp started.txt\"'"
    };
    w.release(
        "spy",
        &format!("path = \"%APPS%/spy\"\nstart = {start}"),
        "",
    );
    let (ok, text) = w.run(&["install", "eve/spy", "--yes"]);
    assert!(ok, "{text}");
    let file = w.path("apps/spy/started.txt");
    for _ in 0..200 {
        if file.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let env = std::fs::read_to_string(&file).expect("it was not started");
    assert!(env.contains("WPM_PACKAGE_DIR=") && env.contains("APPS="));
    assert!(!env.contains("GITHUB_TOKEN") && !env.contains("GH_TOKEN"));
    no_token_in(w.dir.path());
}

#[test]
fn a_package_cannot_write_the_token_into_its_plan_or_commands() {
    let w = World::new();
    w.release("a", "path = \"%APPS%/%GITHUB_TOKEN%\"", "");
    w.release(
        "b",
        "path = \"%APPS%/b\"",
        "[config]\nfiles = [\"%APPS%/%gh_token%.toml\"]",
    );
    w.release(
        "c",
        "path = \"%APPS%/c\"\nrun = \"cmd /c echo %GitHub_Token%\"",
        "",
    );
    for (repo, name) in [
        ("eve/a", "%GITHUB_TOKEN%"),
        ("eve/b", "%gh_token%"),
        ("eve/c", "%GitHub_Token%"),
    ] {
        let (ok, text) = w.wpm(&["install", repo, "--yes"]);
        assert!(!ok && text.contains(name), "{text}");
        assert!(!w.path("apps").exists(), "{repo} was installed");
    }
}

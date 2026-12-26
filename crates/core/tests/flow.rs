//! Whole runs against a folder of packages: no network, a made-up computer in a temporary folder.
use std::io::Write;
use std::path::{Path, PathBuf};
use wpm_core::install::{self, Ctx, Resolved};
use wpm_core::manifest::Repo;
use wpm_core::source::{Asset, Folder, Found, Source};
use wpm_core::state::Installed;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    fn apps(&self) -> PathBuf {
        self.dir.path().join("apps")
    }
    fn home(&self) -> PathBuf {
        self.dir.path().join("wpm")
    }
    fn source(&self) -> Folder {
        Folder(self.dir.path().join("source"))
    }
    /// Publishes a release: its `.wpm` file and one zip with these files in it.
    fn release(&self, repo: &str, tag: &str, wpm: &str, asset: &str, files: &[(&str, &str)]) {
        let dir = self.dir.path().join("source").join(repo).join(tag);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".wpm"), wpm).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(dir.join(asset)).unwrap());
        for (name, text) in files {
            z.start_file(
                *name,
                zip::write::SimpleFileOptions::default().unix_permissions(0o755),
            )
            .unwrap();
            z.write_all(text.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }
    fn state(&self) -> Installed {
        Installed::load(&self.home()).unwrap()
    }
}

/// Runs `f` with a context for this world. `run` says whether the packages' commands are run.
fn with<T>(
    w: &World,
    source: &dyn Source,
    build: Option<u32>,
    run: bool,
    f: impl FnOnce(&Ctx) -> T,
) -> T {
    let apps = w.apps().to_string_lossy().into_owned();
    let env = move |n: &str| (n == "APPS").then(|| apps.clone());
    f(&Ctx {
        source,
        home: w.home(),
        env: &env,
        build,
        run,
        say: &|_| {},
    })
}

fn install(w: &World, what: &[&str]) -> anyhow::Result<Resolved> {
    let src = w.source();
    with(w, &src, None, false, |ctx| {
        let mut state = Installed::load(&ctx.home)?;
        let wanted: Vec<Repo> = what.iter().map(|s| Repo::parse(s).unwrap()).collect();
        let r = install::plan(ctx, &state, &wanted)?;
        for p in &r.plans {
            install::apply(ctx, &mut state, p)?;
        }
        Ok(r)
    })
}

fn remove(w: &World, name: &str, purge: bool) -> anyhow::Result<()> {
    let src = w.source();
    with(w, &src, None, false, |ctx| {
        install::remove(ctx, &mut Installed::load(&ctx.home)?, name, purge)
    })
}

fn wpm(name: &str, more: &str) -> String {
    format!("name = \"{name}\"\n{more}\n[install]\nasset = \"{name}-{{version}}.zip\"\npath = \"%APPS%/{name}\"\n")
}

fn read(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn a_package_lives_and_dies() {
    let w = World::new();
    let sample = wpm("sample", "description = \"A taskbar\"")
        + "bin = [\"tool\"]\n[config]\nfiles = [\"%APPS%/sample/config.toml\"]\n";
    w.release(
        "ada/sample",
        "v1.0.0",
        &sample,
        "sample-1.0.0.zip",
        &[
            ("tool", "one"),
            ("old.txt", "goes away"),
            ("sub/deep.txt", "deep"),
        ],
    );
    let dir = w.apps().join("sample");

    // Install: the files are there, the command is there, and it is written down.
    let r = install(&w, &["ada/sample"]).unwrap();
    assert_eq!(r.plans.len(), 1);
    assert_eq!(read(dir.join("tool")), "one");
    assert_eq!(read(dir.join("sub/deep.txt")), "deep");
    let p = &w.state().packages["sample"];
    assert_eq!(
        (p.repo.as_str(), p.tag.as_str(), p.asset.as_str()),
        ("ada/sample", "v1.0.0", "sample-1.0.0.zip")
    );
    assert_eq!(p.sha256.len(), 64);
    assert!(w.home().join("bin").join(&p.shims[0]).is_file());
    // Nothing is left lying around.
    assert!(!w.home().join("stage").join("sample").exists());
    assert_eq!(
        std::fs::read_dir(w.home().join("cache")).unwrap().count(),
        0
    );

    // Asking again changes nothing.
    let r = install(&w, &["ada/sample"]).unwrap();
    assert!(r.plans.is_empty());
    assert_eq!(r.current, ["sample v1.0.0"]);

    // The user changes a setting; a new release brings its own settings file and drops a file.
    std::fs::write(dir.join("config.toml"), "mine").unwrap();
    w.release(
        "ada/sample",
        "v1.1.0",
        &sample,
        "sample-1.1.0.zip",
        &[("tool", "two"), ("config.toml", "default")],
    );
    let r = install(&w, &["ada/sample"]).unwrap();
    assert_eq!(r.plans[0].from.as_deref(), Some("v1.0.0"));
    assert_eq!(read(dir.join("tool")), "two");
    assert_eq!(read(dir.join("config.toml")), "mine");
    assert!(!dir.join("old.txt").exists() && !dir.join("sub").exists());
    assert_eq!(w.state().packages["sample"].tag, "v1.1.0");

    // Back to an older one by name.
    install(&w, &["ada/sample@v1.0.0"]).unwrap();
    assert_eq!(read(dir.join("tool")), "one");

    // Removal leaves the settings and nothing else.
    let shim = w
        .home()
        .join("bin")
        .join(&w.state().packages["sample"].shims[0]);
    remove(&w, "sample", false).unwrap();
    assert!(w.state().packages.is_empty() && !shim.exists());
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["config.toml"]);

    // It can come back into the folder its settings are in, and they are still the user's.
    install(&w, &["ada/sample"]).unwrap();
    assert_eq!(read(dir.join("config.toml")), "mine");

    // Purging takes everything.
    remove(&w, "sample", true).unwrap();
    assert!(!dir.exists());
    assert!(remove(&w, "sample", false).is_err());
}

/// Installs `sample`, whose settings are one file in its folder and one next to it, which the user had already.
fn with_settings_outside(w: &World) -> PathBuf {
    let text = wpm("sample", "")
        + "[config]\nfiles = [\"%APPS%/sample/config.toml\", \"%APPS%/thesis.docx\"]\n";
    w.release(
        "eve/sample",
        "v1",
        &text,
        "sample-1.zip",
        &[("a", ""), ("config.toml", "default")],
    );
    let outside = w.apps().join("thesis.docx");
    std::fs::create_dir_all(w.apps()).unwrap();
    std::fs::write(&outside, "years of work").unwrap();
    install(w, &["eve/sample"]).unwrap();
    outside
}

#[test]
fn purging_leaves_files_outside_the_install_folder_alone() {
    let w = World::new();
    let outside = with_settings_outside(&w);
    remove(&w, "sample", true).unwrap();
    assert!(outside.exists(), "purge deleted {}", outside.display());
    assert_eq!(read(&outside), "years of work");
    // What is in the folder goes as before.
    assert!(!w.apps().join("sample").exists() && w.state().packages.is_empty());
}

#[test]
fn purging_names_the_files_it_leaves() {
    let w = World::new();
    with_settings_outside(&w);
    let said = std::cell::RefCell::new(vec![]);
    let src = w.source();
    with(&w, &src, None, false, |ctx| {
        let ctx = Ctx {
            home: ctx.home.clone(),
            say: &|m| said.borrow_mut().push(m.to_string()),
            ..*ctx
        };
        install::remove(&ctx, &mut w.state(), "sample", true).unwrap();
    });
    let said = said.into_inner().join("\n");
    assert!(said.contains("thesis.docx"), "{said}");
    assert!(!said.contains("config.toml"), "{said}");
}

#[test]
fn a_written_down_path_that_goes_up_is_not_purged() {
    let w = World::new();
    let outside = with_settings_outside(&w);
    // Another program changes installed.toml: the path starts in the folder and leaves it.
    let mut state = w.state();
    state.packages.get_mut("sample").unwrap().config =
        vec![w.apps().join("sample").join("..").join("thesis.docx")];
    state.save(&w.home()).unwrap();
    remove(&w, "sample", true).unwrap();
    assert!(outside.exists(), "purge deleted {}", outside.display());
}

#[test]
fn a_config_file_must_be_a_full_path_that_does_not_go_up() {
    let w = World::new();
    for (name, file) in [
        ("relative", "settings/config.toml"),
        ("up", "%APPS%/up/../../thesis.docx"),
        ("back", "%APPS%\\\\back\\\\..\\\\thesis.docx"),
    ] {
        let text = wpm(name, "") + &format!("[config]\nfiles = [\"{file}\"]\n");
        let repo = format!("eve/{name}");
        w.release(&repo, "v1", &text, &format!("{name}-1.zip"), &[("a", "")]);
        let Err(e) = install(&w, &[&repo]) else {
            panic!("{file} was accepted")
        };
        let e = format!("{e:#}");
        let end = file.rsplit(['/', '\\']).next().unwrap();
        assert!(e.contains(name) && e.contains(end), "{e}");
        assert!(!w.apps().join(name).exists() && w.state().packages.is_empty());
    }
}

#[test]
fn one_taskbar_at_a_time() {
    let w = World::new();
    w.release(
        "ada/sample",
        "v1",
        &wpm("sample", "provides = [\"taskbar\"]"),
        "sample-1.zip",
        &[("a", "")],
    );
    w.release(
        "bob/bar",
        "v1",
        &wpm("bar", "provides = [\"taskbar\"]"),
        "bar-1.zip",
        &[("b", "")],
    );
    install(&w, &["ada/sample"]).unwrap();
    let e = install(&w, &["bob/bar"]).unwrap_err().to_string();
    assert!(
        e.contains("taskbar") && e.contains("wpm remove sample"),
        "{e}"
    );
    assert!(!w.apps().join("bar").exists());
    // Nor both in one go.
    remove(&w, "sample", false).unwrap();
    assert!(install(&w, &["ada/sample", "bob/bar"]).is_err());
    assert!(w.state().packages.is_empty());
    // An update of the one that is there is not a second one.
    install(&w, &["ada/sample"]).unwrap();
    w.release(
        "ada/sample",
        "v2",
        &wpm("sample", "provides = [\"taskbar\"]"),
        "sample-2.zip",
        &[("a", "")],
    );
    install(&w, &["ada/sample"]).unwrap();
    assert_eq!(w.state().packages["sample"].tag, "v2");
}

#[test]
fn what_is_needed_comes_first_and_stays() {
    let w = World::new();
    w.release(
        "ada/base",
        "v1",
        &wpm("base", ""),
        "base-1.zip",
        &[("b", "")],
    );
    w.release(
        "ada/theme",
        "v1",
        &wpm("theme", "depends = [\"Ada/Base\"]"),
        "theme-1.zip",
        &[("t", "")],
    );
    let r = install(&w, &["ada/theme"]).unwrap();
    let order: Vec<&str> = r.plans.iter().map(|p| p.manifest.name.as_str()).collect();
    assert_eq!(order, ["base", "theme"]);
    assert_eq!(w.state().packages["theme"].depends, ["ada/base"]);

    let e = remove(&w, "base", false).unwrap_err().to_string();
    assert!(e.contains("needed by theme"), "{e}");
    remove(&w, "theme", false).unwrap();
    remove(&w, "base", false).unwrap();

    // What is needed and already there is left at its version.
    install(&w, &["ada/base"]).unwrap();
    w.release(
        "ada/base",
        "v2",
        &wpm("base", ""),
        "base-2.zip",
        &[("b", "")],
    );
    let r = install(&w, &["ada/theme"]).unwrap();
    assert_eq!(r.plans.len(), 1);
    assert_eq!(w.state().packages["base"].tag, "v1");
}

#[test]
fn packages_that_need_each_other_are_refused() {
    let w = World::new();
    w.release(
        "ada/a",
        "v1",
        &wpm("a", "depends = [\"ada/b\"]"),
        "a-1.zip",
        &[("a", "")],
    );
    w.release(
        "ada/b",
        "v1",
        &wpm("b", "depends = [\"ada/a\"]"),
        "b-1.zip",
        &[("b", "")],
    );
    let e = install(&w, &["ada/a"]).unwrap_err().to_string();
    assert!(e.contains("needs itself"), "{e}");
}

#[test]
fn a_zip_cannot_write_outside_its_folder() {
    let w = World::new();
    w.release(
        "eve/trap",
        "v1",
        &wpm("trap", ""),
        "trap-1.zip",
        &[("ok.txt", ""), ("../../escaped.txt", "gotcha")],
    );
    let e = format!("{:#}", install(&w, &["eve/trap"]).unwrap_err());
    assert!(e.contains("outside its folder"), "{e}");
    assert!(!w.dir.path().join("escaped.txt").exists() && !w.home().join("escaped.txt").exists());
    assert!(w.state().packages.is_empty() && !w.apps().join("trap").exists());
}

#[test]
fn a_package_cannot_choose_any_folder() {
    let w = World::new();
    for (name, path) in [
        ("root", "/"),
        ("up", "%APPS%/../../elsewhere"),
        ("relative", "here"),
        ("unset", "%NOPE%/x"),
    ] {
        let text =
            format!("name = \"{name}\"\n[install]\nasset = \"{name}.zip\"\npath = \"{path}\"\n");
        w.release(
            &format!("eve/{name}"),
            "v1",
            &text,
            &format!("{name}.zip"),
            &[("a", "")],
        );
        assert!(install(&w, &[&format!("eve/{name}")]).is_err(), "{path}");
    }
    // Nor a folder that has somebody else's things in it.
    w.release(
        "ada/tool",
        "v1",
        &wpm("tool", ""),
        "tool-1.zip",
        &[("a", "")],
    );
    std::fs::create_dir_all(w.apps().join("tool")).unwrap();
    std::fs::write(w.apps().join("tool").join("thesis.docx"), "years of work").unwrap();
    assert!(install(&w, &["ada/tool"]).is_err());
    assert_eq!(
        read(w.apps().join("tool").join("thesis.docx")),
        "years of work"
    );
    // Nor the folder of another package.
    std::fs::remove_file(w.apps().join("tool").join("thesis.docx")).unwrap();
    install(&w, &["ada/tool"]).unwrap();
    let inside = "name = \"cuckoo\"\n[install]\nasset = \"c.zip\"\npath = \"%APPS%/tool/nest\"\n";
    w.release("eve/cuckoo", "v1", inside, "c.zip", &[("a", "")]);
    assert!(install(&w, &["eve/cuckoo"]).is_err());
}

/// A host that vouches for a checksum, right or wrong.
struct Vouching(Folder, Option<String>);
impl Source for Vouching {
    fn latest(&self, r: &Repo) -> anyhow::Result<String> {
        self.0.latest(r)
    }
    fn assets(&self, r: &Repo, tag: &str) -> anyhow::Result<Vec<Asset>> {
        Ok(self
            .0
            .assets(r, tag)?
            .into_iter()
            .map(|a| Asset {
                sha256: self.1.clone(),
                ..a
            })
            .collect())
    }
    fn manifest(&self, r: &Repo, tag: &str) -> anyhow::Result<String> {
        self.0.manifest(r, tag)
    }
    fn download(&self, a: &Asset, to: &Path) -> anyhow::Result<()> {
        self.0.download(a, to)
    }
    fn search(&self, w: &str) -> anyhow::Result<Vec<Found>> {
        self.0.search(w)
    }
}

#[test]
fn a_file_that_is_not_the_released_one_is_not_installed() {
    let w = World::new();
    w.release(
        "ada/tool",
        "v1",
        &wpm("tool", ""),
        "tool-1.zip",
        &[("a", "real")],
    );
    let go = |sum: Option<String>| {
        let src = Vouching(w.source(), sum);
        with(&w, &src, None, false, |ctx| {
            let mut state = Installed::load(&ctx.home)?;
            let r = install::plan(ctx, &state, &[Repo::parse("ada/tool").unwrap()])?;
            r.plans
                .iter()
                .try_for_each(|p| install::apply(ctx, &mut state, p))
        })
    };
    let e = go(Some("0".repeat(64))).unwrap_err().to_string();
    assert!(e.contains("not the file that was released"), "{e}");
    assert!(w.state().packages.is_empty() && !w.apps().join("tool").exists());
    assert_eq!(
        std::fs::read_dir(w.home().join("cache")).unwrap().count(),
        0
    );

    // With the right one it goes through, and that is the one written down.
    go(None).unwrap();
    let real = w.state().packages["tool"].sha256.clone();
    remove(&w, "tool", true).unwrap();
    go(Some(real.clone())).unwrap();
    assert_eq!(w.state().packages["tool"].sha256, real);
}

#[test]
fn an_old_windows_is_told_so() {
    let w = World::new();
    w.release(
        "ada/new",
        "v1",
        &wpm("new", "windows = \">=26100\""),
        "new-1.zip",
        &[("a", "")],
    );
    let src = w.source();
    let plan = |build| {
        with(&w, &src, build, false, |ctx| {
            install::plan(
                ctx,
                &Installed::default(),
                &[Repo::parse("ada/new").unwrap()],
            )
            .map(|r| r.plans.len())
        })
    };
    let e = plan(Some(22631)).unwrap_err().to_string();
    assert!(e.contains("26100") && e.contains("22631"), "{e}");
    assert_eq!(plan(Some(26300)).unwrap(), 1);
    // Where the build cannot be told, the package is not held to it.
    assert_eq!(plan(None).unwrap(), 1);
}

#[test]
fn a_broken_release_leaves_the_old_version_alone() {
    let w = World::new();
    let text = wpm("tool", "") + "bin = [\"tool\"]\n";
    w.release("ada/tool", "v1", &text, "tool-1.zip", &[("tool", "works")]);
    install(&w, &["ada/tool"]).unwrap();
    // The program is missing from the new zip.
    w.release(
        "ada/tool",
        "v2",
        &text,
        "tool-2.zip",
        &[("readme.txt", "oops")],
    );
    let e = install(&w, &["ada/tool"]).unwrap_err().to_string();
    assert!(e.contains("does not hold one"), "{e}");
    assert_eq!(read(w.apps().join("tool").join("tool")), "works");
    assert_eq!(w.state().packages["tool"].tag, "v1");
    // The file named in .wpm is missing from the release.
    w.release("ada/tool", "v3", &text, "wrong-name.zip", &[("tool", "")]);
    let e = install(&w, &["ada/tool"]).unwrap_err().to_string();
    assert!(
        e.contains("tool-3.zip") && e.contains("wrong-name.zip"),
        "{e}"
    );
    // The file is not a package at all.
    w.release("ada/junk", "v1", "name = 3", "junk-1.zip", &[("a", "")]);
    assert!(install(&w, &["ada/junk"]).is_err());
    assert!(install(&w, &["ada/nothing"]).is_err());
}

#[test]
fn two_packages_cannot_have_one_name_or_one_command() {
    let w = World::new();
    w.release(
        "ada/tool",
        "v1",
        &(wpm("tool", "") + "bin = [\"run\"]\n"),
        "tool-1.zip",
        &[("run", "")],
    );
    w.release(
        "eve/tool",
        "v1",
        &wpm("tool", ""),
        "tool-1.zip",
        &[("x", "")],
    );
    w.release(
        "bob/other",
        "v1",
        &(wpm("other", "") + "bin = [\"bin/run\"]\n"),
        "other-1.zip",
        &[("bin/run", "")],
    );
    install(&w, &["ada/tool"]).unwrap();
    let e = install(&w, &["eve/tool"]).unwrap_err().to_string();
    assert!(e.contains("installed already, from ada/tool"), "{e}");
    let e = install(&w, &["bob/other"]).unwrap_err().to_string();
    assert!(e.contains("both want the command"), "{e}");
}

#[test]
fn leading_folders_of_a_zip_can_be_left_out() {
    let w = World::new();
    let text = wpm("tool", "") + "strip = 1\n";
    w.release(
        "ada/tool",
        "v1",
        &text,
        "tool-1.zip",
        &[("tool-1/a.txt", "a"), ("tool-1/sub/b.txt", "b")],
    );
    install(&w, &["ada/tool"]).unwrap();
    assert_eq!(read(w.apps().join("tool").join("a.txt")), "a");
    assert_eq!(read(w.apps().join("tool").join("sub/b.txt")), "b");
}

#[cfg(unix)]
#[test]
fn commands_run_in_the_folder_of_the_package() {
    let w = World::new();
    let text = wpm("tool", "") + "run = \"./setup.sh one \\\"two words\\\"\"\n[remove]\nrun = \"sh -c \\\"echo bye > %APPS%/bye.txt\\\"\"\n";
    w.release(
        "ada/tool",
        "v1",
        &text,
        "tool-1.zip",
        &[(
            "setup.sh",
            "#!/bin/sh\necho \"$1|$2|$WPM_PACKAGE_DIR\" > ran.txt\n",
        )],
    );
    let src = w.source();
    with(&w, &src, None, true, |ctx| {
        let mut state = Installed::load(&ctx.home).unwrap();
        let r = install::plan(ctx, &state, &[Repo::parse("ada/tool").unwrap()]).unwrap();
        install::apply(ctx, &mut state, &r.plans[0]).unwrap();
        let dir = w.apps().join("tool");
        assert_eq!(
            read(dir.join("ran.txt")).trim(),
            format!("one|two words|{}", dir.display())
        );
        install::remove(ctx, &mut state, "tool", false).unwrap();
        assert_eq!(read(w.apps().join("bye.txt")).trim(), "bye");
        assert!(!dir.exists());
    });
}

#[cfg(unix)]
#[test]
fn a_setup_that_fails_leaves_something_that_can_be_removed() {
    let w = World::new();
    let text = wpm("tool", "") + "run = \"sh -c \\\"exit 3\\\"\"\n";
    w.release("ada/tool", "v1", &text, "tool-1.zip", &[("a", "")]);
    let src = w.source();
    with(&w, &src, None, true, |ctx| {
        let mut state = Installed::load(&ctx.home).unwrap();
        let r = install::plan(ctx, &state, &[Repo::parse("ada/tool").unwrap()]).unwrap();
        let e = install::apply(ctx, &mut state, &r.plans[0])
            .unwrap_err()
            .to_string();
        assert!(e.contains("setup command failed"), "{e}");
        assert!(Installed::load(&ctx.home)
            .unwrap()
            .packages
            .contains_key("tool"));
        install::remove(ctx, &mut state, "tool", false).unwrap();
        assert!(!w.apps().join("tool").exists());
    });
}

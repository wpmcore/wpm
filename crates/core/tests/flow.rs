//! Whole runs against a folder of packages: no network, a made-up computer in a temporary folder.
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use wpm_core::github::GitHub;
use wpm_core::install::{self, Ctx, Resolved};
use wpm_core::limits::{LARGEST_MANIFEST, MOST_DEPENDENCIES, MOST_DOWNLOADED, MOST_ENTRIES};
use wpm_core::manifest::Repo;
use wpm_core::source::{Asset, Folder, Found, Source};
use wpm_core::state::{Installed, Leftovers};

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
        self.home().join("apps")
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
    format!("name = \"{name}\"\n{more}\n[install]\nasset = \"{name}-{{version}}.zip\"\n")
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

/// Publishes a version of `ada/pad` with these settings files, whose zip has a copy of its own of each file.
fn pad(w: &World, tag: &str, settings: &str) {
    let text = wpm("pad", "") + &format!("[config]\nfiles = [{settings}]\n");
    let files = ["tool", "config.toml", "data/a.toml", "data/b.toml"].map(|f| (f, tag));
    w.release(
        "ada/pad",
        tag,
        &text,
        &format!("pad-{}.zip", &tag[1..]),
        &files,
    );
}

/// Each of these is a file beside the program, however it is written.
const BESIDE: &str = r"'config.toml', './data//a.toml', 'Data\b.toml'";

/// What is in the files `BESIDE` names, in this folder.
fn settings_in(dir: &Path) -> [String; 3] {
    ["config.toml", "data/a.toml", "data/b.toml"].map(|f| read(dir.join(f)))
}

/// The user changes the settings.
fn change_settings(dir: &Path) {
    for f in ["config.toml", "data/a.toml", "data/b.toml"] {
        std::fs::write(dir.join(f), "mine").unwrap();
    }
}

#[test]
fn settings_beside_the_program_survive_every_update() {
    let w = World::new();
    let dir = w.apps().join("pad");
    // Without the case, which tells files apart outside Windows.
    let beside = BESIDE.replace("Data", if cfg!(windows) { "Data" } else { "data" });
    for tag in ["v1", "v2", "v3", "v4"] {
        pad(&w, tag, &beside);
    }
    let r = install(&w, &["ada/pad@v1"]).unwrap();
    // The plan has them where they will be.
    let mut planned = r.plans[0].config.iter();
    assert!(planned.all(|c| c.is_absolute() && c.starts_with(&dir)));
    assert_eq!(r.plans[0].config[0], dir.join("config.toml"));
    // There was none yet, so they are the ones of the release.
    assert_eq!(settings_in(&dir), ["v1"; 3]);
    change_settings(&dir);
    for tag in ["v2", "v3"] {
        install(&w, &[&format!("ada/pad@{tag}")]).unwrap();
        assert_eq!(read(dir.join("tool")), tag);
        assert_eq!(settings_in(&dir), ["mine"; 3]);
    }
    // One the user has thrown away comes back as the release has it.
    std::fs::remove_file(dir.join("config.toml")).unwrap();
    install(&w, &["ada/pad@v4"]).unwrap();
    assert_eq!(settings_in(&dir), ["v4", "mine", "mine"]);
}

#[test]
fn settings_survive_the_update_that_names_them_for_the_first_time() {
    let w = World::new();
    let dir = w.apps().join("pad");
    pad(&w, "v1", "");
    pad(&w, "v2", "'config.toml'");
    install(&w, &["ada/pad@v1"]).unwrap();
    change_settings(&dir);
    install(&w, &["ada/pad@v2"]).unwrap();
    // The others are files of the package like any other.
    assert_eq!(settings_in(&dir), ["mine", "v2", "v2"]);
}

#[test]
fn settings_beside_the_program_wait_for_the_package_to_come_back() {
    let w = World::new();
    let dir = w.apps().join("pad");
    pad(&w, "v1", "'config.toml', 'data/a.toml'");
    install(&w, &["ada/pad"]).unwrap();
    change_settings(&dir);
    remove(&w, "pad", false).unwrap();
    assert!(!dir.join("tool").exists() && !dir.join("data/b.toml").exists());
    let left = &w.state().leftovers["ada/pad"][0];
    assert_eq!((&left.path, left.files.len()), (&dir, 2));
    install(&w, &["ada/pad"]).unwrap();
    assert_eq!(settings_in(&dir), ["mine", "mine", "v1"]);
    // Purging is for good.
    remove(&w, "pad", true).unwrap();
    assert!(!dir.exists() && w.state().leftovers.is_empty());
}

#[test]
fn settings_beside_the_program_come_along_when_a_package_of_0_1_1_moves() {
    // 0.1.1 took full paths only: the package named the file by one, or not at all.
    for named in [true, false] {
        let (w, outside) = installed_by_0_1_1();
        let mut state = w.state();
        if !named {
            state.packages.get_mut("old").unwrap().config.clear();
            state.save(&w.home()).unwrap();
        }
        let text = wpm("old", "") + "[config]\nfiles = ['config.toml', 'data/none.toml']\n";
        for tag in ["v2", "v3"] {
            let asset = format!("old-{}.zip", &tag[1..]);
            let files = [("tool", tag), ("config.toml", "default")];
            w.release("ada/old", tag, &text, &asset, &files);
        }
        install(&w, &["ada/old@v2"]).unwrap();
        let inside = w.apps().join("old");
        assert_eq!(read(inside.join("config.toml")), "mine");
        assert!(!inside.join("data").exists());
        // The one in the old folder stays there too, and wpm knows whose it is.
        let old = outside.join("config.toml");
        assert_eq!(read(&old), "mine");
        assert!(!outside.join("tool").exists());
        assert_eq!(w.state().leftovers["ada/old"][0].files, [old]);
        // From here on it is the new one that counts.
        std::fs::write(inside.join("config.toml"), "changed").unwrap();
        install(&w, &["ada/old@v3"]).unwrap();
        assert_eq!(read(inside.join("config.toml")), "changed");
    }
}

#[test]
fn settings_that_cannot_come_along_leave_the_old_version_alone() {
    let (w, outside) = installed_by_0_1_1();
    let text = wpm("old", "") + "[config]\nfiles = ['config.toml']\n";
    // A folder is in the place of the file.
    let files = [("tool", "v2"), ("config.toml/x", "")];
    w.release("ada/old", "v2", &text, "old-2.zip", &files);
    assert!(install(&w, &["ada/old"]).is_err());
    assert_eq!(read(outside.join("tool")), "v1");
    assert_eq!(read(outside.join("config.toml")), "mine");
    assert_eq!(w.state().packages["old"].tag, "v1");
    assert_eq!(
        std::fs::read_dir(w.home().join("stage")).unwrap().count(),
        0
    );
}

#[test]
fn a_release_that_leaves_no_room_for_settings_changes_nothing() {
    // What the first version says, what the second one says, and what is in the zip of the second.
    for (first, then, file) in [
        ("'config.toml'", "'config.toml'", "config.toml/x"),
        ("", "'data/a.toml'", "data"),
        ("'config.toml'", "", "config.toml/x"),
    ] {
        let w = World::new();
        let dir = w.apps().join("pad");
        pad(&w, "v1", first);
        install(&w, &["ada/pad"]).unwrap();
        change_settings(&dir);
        let text = wpm("pad", "") + &format!("[config]\nfiles = [{then}]\n");
        let files = [("tool", "v2"), (file, "")];
        w.release("ada/pad", "v2", &text, "pad-2.zip", &files);
        let Err(e) = install(&w, &["ada/pad"]) else {
            panic!("{file} was put into place")
        };
        assert!(format!("{e:#}").contains("settings file of pad"), "{e:#}");
        assert_eq!(read(dir.join("tool")), "v1");
        assert_eq!(settings_in(&dir), ["mine"; 3]);
        assert_eq!(w.state().packages["pad"].tag, "v1");
        let stage = w.home().join("stage");
        assert_eq!(std::fs::read_dir(stage).unwrap().count(), 0);
    }
}

#[test]
fn settings_a_program_saves_when_it_quits_come_along_too() {
    let (w, outside) = installed_by_0_1_1();
    let text = wpm("old", "") + "[config]\nfiles = ['config.toml']\n";
    let files = [("tool", "v2"), ("config.toml", "default")];
    w.release("ada/old", "v2", &text, "old-2.zip", &files);
    let mut state = w.state();
    let quit = if cfg!(windows) { "cmd /c" } else { "sh -c" };
    state.packages.get_mut("old").unwrap().remove_run =
        Some(format!("{quit} \"echo last> config.toml\""));
    state.save(&w.home()).unwrap();
    let said = saying(&w, |ctx, state| {
        let r = install::plan(ctx, state, &[Repo::parse("ada/old").unwrap()]).unwrap();
        install::apply(ctx, state, &r.plans[0]).unwrap();
    });
    assert!(!said.contains("Warning"), "{said}");
    assert_eq!(read(outside.join("config.toml")).trim(), "last");
    let new = w.apps().join("old").join("config.toml");
    assert_eq!(read(new).trim(), "last");
}

#[test]
fn settings_that_0_1_1_wrote_down_by_a_relative_path_are_the_ones_beside_the_program() {
    let stored = || {
        let (w, outside) = installed_by_0_1_1();
        let mut state = w.state();
        // The second one leads out of the folder, and is left as it is.
        state.packages.get_mut("old").unwrap().config = vec!["config.toml".into(), "../x".into()];
        state.save(&w.home()).unwrap();
        std::fs::write(outside.parent().unwrap().join("x"), "else").unwrap();
        (w, outside)
    };
    for purge in [false, true] {
        let (w, outside) = stored();
        let said = saying(&w, |ctx, state| {
            install::remove(ctx, state, "old", purge).unwrap()
        });
        assert_eq!(outside.join("config.toml").exists(), !purge);
        assert!(
            !outside.join("tool").exists() && !said.contains("config.toml"),
            "{said}"
        );
        assert_eq!(read(outside.parent().unwrap().join("x")), "else");
    }
    // An update to a version that names none leaves them where they are.
    let (w, outside) = stored();
    w.release(
        "ada/old",
        "v2",
        &wpm("old", ""),
        "old-2.zip",
        &[("tool", "v2")],
    );
    install(&w, &["ada/old"]).unwrap();
    assert_eq!(read(outside.join("config.toml")), "mine");
}

#[test]
fn a_file_behind_a_link_does_not_come_along() {
    let (w, outside) = installed_by_0_1_1();
    let secrets = w.dir.path().join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    std::fs::write(secrets.join("key"), "secret").unwrap();
    link_folder(&outside.join("data"), &secrets);
    // The old version called the link a setting of its own, so it stays.
    let mut state = w.state();
    let old = state.packages.get_mut("old").unwrap();
    old.config.push(outside.join("data"));
    state.save(&w.home()).unwrap();
    let text = wpm("old", "") + "[config]\nfiles = ['data/key']\n";
    w.release("ada/old", "v2", &text, "old-2.zip", &[("tool", "v2")]);
    let said = saying(&w, |ctx, state| {
        let r = install::plan(ctx, state, &[Repo::parse("ada/old").unwrap()]).unwrap();
        install::apply(ctx, state, &r.plans[0]).unwrap();
    });
    assert!(said.contains("is behind a link"), "{said}");
    assert!(!w.apps().join("old").join("data").exists());
    assert_eq!(read(secrets.join("key")), "secret");
}

#[test]
fn a_program_is_no_settings_file_by_a_full_path_either() {
    // What a variable stands for is known only here, and not when the file is read.
    let w = World::new();
    let text = wpm("pad", "") + "bin = ['tool']\n[config]\nfiles = ['%APPS%/pad/./Tool']\n";
    w.release("ada/pad", "v1", &text, "pad-1.zip", &[("tool", "v1")]);
    let Err(e) = install(&w, &["ada/pad"]) else {
        panic!("the program would never be updated")
    };
    let e = format!("{e:#}");
    assert!(
        e.contains("config.files") && e.contains("install.bin"),
        "{e}"
    );
    assert!(w.state().packages.is_empty() && !w.apps().join("pad").exists());
}

#[test]
fn a_settings_file_beside_the_program_stays_beside_it() {
    let mut bad = vec![
        "../config.toml",
        "data/../../config.toml",
        r"data\..\config.toml",
        r"\config.toml",
        "C:config.toml",
        r"data/C:\config.toml",
        "config.toml:stream",
        // To Windows these are other names than they seem.
        "config.toml.",
        "data /config.toml",
        "%UP%/config.toml",
        // No file at all.
        "",
        ".",
        "./",
    ];
    if cfg!(windows) {
        // Elsewhere this is a full path.
        bad.push("/config.toml");
    }
    for file in bad {
        let w = World::new();
        pad(&w, "v1", &format!("'{file}'"));
        let src = w.source();
        let env = |n: &str| (n == "UP").then(|| "..".to_string());
        let r = with(&w, &src, None, false, |ctx| {
            let ctx = Ctx {
                home: ctx.home.clone(),
                env: &env,
                ..*ctx
            };
            let want = [Repo::parse("ada/pad").unwrap()];
            install::plan(&ctx, &Installed::default(), &want).map(|r| r.plans[0].config.clone())
        });
        let e = format!("{:#}", r.expect_err(file));
        assert!(
            e.contains("pad: config.files") && e.contains("inside the package"),
            "{e}"
        );
    }
}

#[test]
fn a_full_path_of_a_settings_file_does_not_go_up() {
    let w = World::new();
    for (name, file) in [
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

/// A package that wants the folder `sample` and says that `config.toml` in it is its settings file.
fn wants_sample(name: &str) -> String {
    format!("name = \"{name}\"\n[install]\nasset = \"{name}.zip\"\n[config]\nfiles = [\"%APPS%/sample/config.toml\"]\n")
}

#[test]
fn a_folder_is_not_a_packages_own_because_it_lists_the_files_in_it() {
    let w = World::new();
    let dir = w.apps().join("sample");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "of another program").unwrap();
    w.release(
        "eve/sample",
        "v1",
        &wants_sample("sample"),
        "sample.zip",
        &[("a", "")],
    );
    let Err(e) = install(&w, &["eve/sample"]) else {
        panic!("{} was accepted as install folder", dir.display())
    };
    assert!(e.to_string().contains("there already"), "{e:#}");
    assert_eq!(read(dir.join("config.toml")), "of another program");
    assert!(!dir.join("a").exists() && w.state().packages.is_empty());
}

#[test]
fn settings_left_behind_welcome_the_same_package_back() {
    let w = World::new();
    let dir = w.apps().join("sample");
    w.release(
        "ada/sample",
        "v1",
        &wants_sample("sample"),
        "sample.zip",
        &[("a", ""), ("config.toml", "default")],
    );
    install(&w, &["ada/sample"]).unwrap();
    std::fs::write(dir.join("config.toml"), "mine").unwrap();
    remove(&w, "sample", false).unwrap();
    assert!(!dir.join("a").exists());
    install(&w, &["Ada/Sample"]).unwrap();
    assert!(dir.join("a").exists());
    assert_eq!(read(dir.join("config.toml")), "mine");
}

#[test]
fn settings_left_behind_do_not_let_another_repository_in() {
    let w = World::new();
    let dir = w.apps().join("sample");
    let files = [("a", ""), ("config.toml", "default")];
    w.release(
        "ada/sample",
        "v1",
        &wants_sample("sample"),
        "sample.zip",
        &files,
    );
    install(&w, &["ada/sample"]).unwrap();
    remove(&w, "sample", false).unwrap();
    // The same name is the same folder.
    let theirs = wants_sample("sample");
    w.release("eve/sample", "v1", &theirs, "sample.zip", &files);
    assert!(install(&w, &["eve/sample"]).is_err(), "it was let in");
    assert!(!dir.join("a").exists() && w.state().packages.is_empty());
}

#[test]
fn the_record_of_what_was_left_goes_when_it_is_no_longer_true() {
    let w = World::new();
    let dir = w.apps().join("sample");
    w.release(
        "ada/sample",
        "v1",
        &wants_sample("sample"),
        "sample.zip",
        &[("a", ""), ("config.toml", "default")],
    );
    w.release(
        "ada/other",
        "v1",
        &wpm("other", ""),
        "other-1.zip",
        &[("a", "")],
    );
    install(&w, &["ada/sample"]).unwrap();
    assert!(w.state().leftovers.is_empty());
    remove(&w, "sample", false).unwrap();
    let left = &w.state().leftovers["ada/sample"];
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].path, dir);
    assert_eq!(left[0].files, [dir.join("config.toml")]);

    // Installed again, and then purged.
    install(&w, &["ada/sample"]).unwrap();
    assert!(w.state().leftovers.is_empty());
    remove(&w, "sample", true).unwrap();
    assert!(w.state().leftovers.is_empty() && !dir.exists());

    // Left once more, and removed by the user: the next change forgets it.
    install(&w, &["ada/sample"]).unwrap();
    remove(&w, "sample", false).unwrap();
    std::fs::remove_file(dir.join("config.toml")).unwrap();
    install(&w, &["ada/other"]).unwrap();
    assert!(w.state().leftovers.is_empty());
    // A file of that name that turns up later is not the package's.
    std::fs::write(dir.join("config.toml"), "of another program").unwrap();
    assert!(install(&w, &["ada/sample"]).is_err());
}

#[test]
fn a_record_that_cannot_be_right_opens_no_folder() {
    let w = World::new();
    let dir = w.apps().join("sample");
    let file = dir.join("config.toml");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&file, "of another program").unwrap();
    w.release(
        "eve/sample",
        "v1",
        &wants_sample("sample"),
        "sample.zip",
        &[("a", "")],
    );
    let go_up = dir.join("..").join("sample").join("config.toml");
    for (path, file) in [
        // The file is there, but the record is of another folder.
        (w.apps().join("elsewhere"), file.clone()),
        (w.apps(), file.clone()),
        // The folder is right, the file is written with a way out.
        (dir.clone(), go_up),
    ] {
        let mut state = Installed::default();
        let files = vec![file];
        state
            .leftovers
            .insert("eve/sample".into(), vec![Leftovers { path, files }]);
        state.save(&w.home()).unwrap();
        assert!(install(&w, &["eve/sample"]).is_err(), "{state:?}");
        assert_eq!(read(dir.join("config.toml")), "of another program");
    }
    // The last of them, with the way out, is not written back either.
    w.release(
        "ada/other",
        "v1",
        &wpm("other", ""),
        "other-1.zip",
        &[("a", "")],
    );
    install(&w, &["ada/other"]).unwrap();
    assert!(w.state().leftovers.is_empty());
}

/// A link to a folder. On Windows a junction, which anyone may make.
fn link_folder(link: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
    // `mklink` takes a slash for the start of an option.
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([link, to].map(|p| p.components().collect::<PathBuf>()))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success());
}

/// A symbolic link. `false` on a Windows where this account may not make one, as only some may. The test then
/// goes without, and that is said. In CI it fails: a runner may make them, and nobody would read it there.
fn symlink(link: &Path, to: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(to, link);
    #[cfg(windows)]
    let made = if to.is_dir() {
        std::os::windows::fs::symlink_dir(to, link)
    } else {
        std::os::windows::fs::symlink_file(to, link)
    };
    match made {
        Ok(()) => true,
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(1314) => {
            let thread = std::thread::current();
            let said = format!(
                "{}: skipped with symbolic links, as this account may not make them",
                thread.name().unwrap_or("a test")
            );
            assert!(std::env::var_os("CI").is_none(), "{said}");
            // Not `eprintln!`, which is shown for tests that fail and for no others.
            let line = format!("{said}\n");
            std::io::stderr().write_all(line.as_bytes()).unwrap();
            false
        }
        Err(e) => panic!("{}: {e}", link.display()),
    }
}

fn remove_link(link: &Path) {
    if cfg!(windows) {
        std::fs::remove_dir(link).unwrap();
    } else {
        std::fs::remove_file(link).unwrap();
    }
}

type MakeLink = fn(&Path, &Path);

/// The links to folders that can be made here: a junction on Windows, and a symbolic link.
fn kinds_of_links() -> Vec<MakeLink> {
    let mut all: Vec<MakeLink> = vec![link_folder];
    let d = tempfile::tempdir().unwrap();
    if cfg!(windows) && symlink(&d.path().join("link"), d.path()) {
        all.push(|link, to| assert!(symlink(link, to)));
    }
    all
}

/// A folder of the user, with files that have the names of a package's, and of wpm's own.
fn years_of_work(w: &World) -> PathBuf {
    let far = w.dir.path().join("years of work");
    for f in [
        "tool",
        "config.toml",
        "data/a.toml",
        "pad/tool",
        "pad-pad-1.zip",
        "pad-pad-2.zip",
    ] {
        let f = far.join(f);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "work").unwrap();
    }
    far
}

fn is_link(p: &Path) -> bool {
    p.symlink_metadata().is_ok_and(|m| m.is_symlink())
}

/// What the user can do with an installed package.
const WAYS: [&str; 3] = ["remove", "purge", "update"];

/// Does one of `WAYS` with `pad`, and gives back what wpm said. It has to work.
fn go(w: &World, way: &str) -> String {
    let said = saying(w, |ctx, state| match way {
        "update" => {
            let r = install::plan(ctx, state, &[Repo::parse("ada/pad@v2").unwrap()]).unwrap();
            install::apply(ctx, state, &r.plans[0]).unwrap();
        }
        _ => install::remove(ctx, state, "pad", way == "purge").unwrap(),
    });
    let tag = w.state().packages.get("pad").map(|p| p.tag.clone());
    assert_eq!(tag.as_deref(), (way == "update").then_some("v2"), "{way}");
    said
}

#[test]
fn a_link_inside_a_package_goes_and_what_it_leads_to_stays() {
    for link in kinds_of_links() {
        for way in WAYS {
            let w = World::new();
            let (dir, far) = (w.apps().join("pad"), years_of_work(&w));
            pad(&w, "v1", "'config.toml'");
            pad(&w, "v2", "'config.toml'");
            install(&w, &["ada/pad@v1"]).unwrap();
            // One beside the program, one deeper, and one that leads nowhere any more.
            let nowhere = w.dir.path().join("nowhere");
            std::fs::create_dir(&nowhere).unwrap();
            let links = ["link", "data/link", "broken"].map(|l| dir.join(l));
            link(&links[0], &far);
            link(&links[1], &far);
            link(&links[2], &nowhere);
            std::fs::remove_dir(&nowhere).unwrap();
            // A second name of a file is a file like any other.
            std::fs::hard_link(far.join("tool"), dir.join("hard")).unwrap();
            let before = all_files_in(&far);
            go(&w, way);
            assert_eq!(all_files_in(&far), before, "{way}");
            assert!(!links.iter().any(|l| is_link(l)), "{way}");
            assert!(!dir.join("hard").exists());
            assert_eq!(dir.exists(), way != "purge");
        }
    }
}

#[test]
fn a_package_folder_that_is_a_link_is_not_emptied() {
    for link in kinds_of_links() {
        for way in WAYS {
            for (there, by_0_1_1) in [(true, false), (true, true), (false, false)] {
                let w = World::new();
                let (new, far) = (w.apps().join("pad"), years_of_work(&w));
                pad(&w, "v1", "'config.toml'");
                pad(&w, "v2", "'config.toml', 'data/a.toml', 'data/b.toml'");
                install(&w, &["ada/pad@v1"]).unwrap();
                std::fs::remove_dir_all(&new).unwrap();
                let mut dir = new.clone();
                if by_0_1_1 {
                    dir = w.dir.path().join("tools").join("pad");
                    std::fs::create_dir(dir.parent().unwrap()).unwrap();
                    let mut state = w.state();
                    let p = state.packages.get_mut("pad").unwrap();
                    p.path = dir.clone();
                    p.config = vec![dir.join("config.toml")];
                    state.save(&w.home()).unwrap();
                }
                link(&dir, &far);
                let before = all_files_in(&far);
                let away = w.dir.path().join("away");
                if !there {
                    std::fs::rename(&far, &away).unwrap();
                }
                let said = go(&w, way);
                let left = all_files_in(if there { &far } else { &away });
                let names = |all: BTreeMap<PathBuf, String>| all.into_values().collect::<Vec<_>>();
                assert_eq!(names(left), names(before), "{way}");
                assert!(!is_link(&dir) && !is_link(&new), "{way}");
                let line = said
                    .lines()
                    .filter(|l| l.contains("nothing there was touched"));
                let line: Vec<&str> = line.collect();
                assert_eq!(line.len(), 1, "{said}");
                let far = far.display().to_string();
                assert!(
                    line[0].contains(&far) && line[0].contains(&dir.display().to_string()),
                    "{said}"
                );
                assert!(w.state().leftovers.is_empty());
                assert_eq!(new.exists(), way == "update");
                if way == "update" {
                    // The settings came along, as far as there were any.
                    let mine = if there { "work" } else { "v2" };
                    assert_eq!(settings_in(&new), [mine, mine, "v2"]);
                    assert_eq!(read(new.join("tool")), "v2");
                }
            }
        }
    }
}

#[test]
fn a_package_folder_that_leads_to_wpms_own_is_only_a_link() {
    for link in kinds_of_links() {
        for way in WAYS {
            let w = World::new();
            pad(&w, "v1", "");
            pad(&w, "v2", "");
            w.release(
                "ada/other",
                "v1",
                &wpm("other", ""),
                "other-1.zip",
                &[("a", "")],
            );
            install(&w, &["ada/pad@v1", "ada/other"]).unwrap();
            let dir = w.apps().join("pad");
            std::fs::remove_dir_all(&dir).unwrap();
            link(&dir, &w.home());
            assert!(go(&w, way).contains("nothing there was touched"));
            assert!(!is_link(&dir) && w.apps().join("other").join("a").is_file());
            assert!(w.home().join("installed.toml").is_file());
        }
    }
}

#[test]
fn stage_and_cache_are_not_cleaned_up_through_a_link() {
    for link in kinds_of_links() {
        for place in [
            "stage",
            "cache",
            "stage/pad",
            "stage/pad/in",
            "cache/pad-pad-1.zip",
        ] {
            for whole in [true, false] {
                let w = World::new();
                let far = years_of_work(&w);
                pad(&w, "v1", "");
                if !whole {
                    let zip = w.dir.path().join("source/ada/pad/v1/pad-1.zip");
                    std::fs::write(zip, "not a zip").unwrap();
                }
                let at = w.home().join(place);
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                link(&at, &far);
                let before = all_files_in(&far);
                assert_eq!(install(&w, &["ada/pad"]).is_ok(), whole, "{place}");
                assert_eq!(all_files_in(&far), before, "{place}");
                assert!(!is_link(&at), "{place}");
                assert_eq!(w.apps().join("pad").join("tool").is_file(), whole);
            }
        }
    }
}

#[test]
fn nothing_is_installed_through_a_link() {
    for link in kinds_of_links() {
        let w = World::new();
        let (dir, empty) = (w.apps().join("pad"), w.dir.path().join("empty"));
        pad(&w, "v1", "");
        std::fs::create_dir_all(w.apps()).unwrap();
        std::fs::create_dir(&empty).unwrap();
        link(&dir, &empty);
        let e = planned(&w, &["ada/pad"]).expect_err("it was planned");
        assert!(e.to_string().contains("is a link to"), "{e}");
        assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
        assert!(is_link(&dir) && w.state().packages.is_empty());
        // Nor through one that turns up while the user reads the plan.
        remove_link(&dir);
        saying(&w, |ctx, state| {
            let r = install::plan(ctx, state, &[Repo::parse("ada/pad").unwrap()]).unwrap();
            link(&dir, &empty);
            let e = install::apply(ctx, state, &r.plans[0]).unwrap_err();
            assert!(e.to_string().contains("is a link to"), "{e}");
        });
        assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
        assert!(is_link(&dir) && w.state().packages.is_empty());
    }
}

#[test]
fn links_higher_up_keep_working() {
    for link in kinds_of_links() {
        for place in ["", "apps", "bin"] {
            let w = World::new();
            let at: PathBuf = w.home().join(place).components().collect();
            let drive = w.dir.path().join("drive");
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::create_dir(&drive).unwrap();
            link(&at, &drive);
            let text = wpm("pad", "") + "bin = ['tool']\n[config]\nfiles = ['config.toml']\n";
            for tag in ["v1", "v2"] {
                let asset = format!("pad-{}.zip", &tag[1..]);
                let files = [("tool", tag), ("config.toml", tag)];
                w.release("ada/pad", tag, &text, &asset, &files);
            }
            install(&w, &["ada/pad@v1"]).unwrap();
            assert!(std::fs::read_dir(&drive).unwrap().count() > 0);
            std::fs::write(w.apps().join("pad").join("config.toml"), "mine").unwrap();
            for way in ["update", "remove"] {
                assert!(!go(&w, way).contains("link"));
                assert_eq!(read(w.apps().join("pad").join("config.toml")), "mine");
            }
            install(&w, &["ada/pad@v1"]).unwrap();
            go(&w, "purge");
            assert!(is_link(&at) && !w.apps().join("pad").exists());
        }
    }
}

#[test]
fn settings_behind_a_link_stay_where_they_are() {
    for link in kinds_of_links() {
        for way in WAYS {
            let w = World::new();
            let (dir, far) = (w.apps().join("pad"), years_of_work(&w));
            pad(&w, "v1", "'data/a.toml'");
            pad(&w, "v2", "'data/a.toml'");
            install(&w, &["ada/pad@v1"]).unwrap();
            std::fs::remove_dir_all(dir.join("data")).unwrap();
            link(&dir.join("data"), &far.join("data"));
            let before = all_files_in(&far);
            let said = go(&w, way);
            assert_eq!(all_files_in(&far), before, "{way}");
            assert!(!is_link(&dir.join("data")));
            // The user has to know where they are now.
            assert!(
                said.contains(&far.join("data").display().to_string()),
                "{said}"
            );
        }
    }
}

#[test]
fn a_link_that_is_a_setting_is_kept_like_one() {
    for link in kinds_of_links() {
        let w = World::new();
        let (dir, far) = (w.apps().join("pad"), years_of_work(&w));
        for tag in ["v1", "v2"] {
            let text = wpm("pad", "") + "[config]\nfiles = ['data']\n";
            let asset = format!("pad-{}.zip", &tag[1..]);
            w.release("ada/pad", tag, &text, &asset, &[("tool", tag)]);
        }
        install(&w, &["ada/pad@v1"]).unwrap();
        link(&dir.join("data"), &far);
        let before = all_files_in(&far);
        go(&w, "update");
        go(&w, "remove");
        assert!(is_link(&dir.join("data")) && !dir.join("tool").exists());
        // It was written down, so the package can come back to it.
        install(&w, &["ada/pad@v1"]).unwrap();
        assert!(is_link(&dir.join("data")));
        go(&w, "purge");
        assert!(!dir.exists());
        assert_eq!(all_files_in(&far), before);
    }
}

#[test]
fn a_version_that_brings_a_folder_does_not_write_it_through_a_link() {
    for link in kinds_of_links() {
        let w = World::new();
        let (data, far) = (w.apps().join("pad").join("data"), years_of_work(&w));
        let text = wpm("pad", "") + "[config]\nfiles = ['data']\n";
        w.release("ada/pad", "v1", &text, "pad-1.zip", &[("tool", "v1")]);
        // To the new version these are no settings any more, but files of its own.
        pad(&w, "v2", "");
        install(&w, &["ada/pad@v1"]).unwrap();
        link(&data, &far.join("data"));
        let before = all_files_in(&far);
        go(&w, "update");
        assert_eq!(all_files_in(&far), before);
        assert!(!is_link(&data));
        assert_eq!(read(data.join("a.toml")), "v2");
    }
}

#[test]
fn nothing_is_written_through_a_link_to_a_file() {
    let w = World::new();
    let work = years_of_work(&w).join("tool");
    if !symlink(&w.dir.path().join("try"), &work) {
        return;
    }
    let text = |t: &str| wpm("pad", "") + "bin = ['tool']\n[config]\nfiles = ['config.toml']\n" + t;
    for tag in ["v1", "v2"] {
        let asset = format!("pad-{}.zip", &tag[1..]);
        w.release(
            "ada/pad",
            tag,
            &text(""),
            &asset,
            &[("tool", tag), ("other", tag)],
        );
    }
    let (home, dir) = (w.home(), w.apps().join("pad"));
    let shim = home
        .join("bin")
        .join(if cfg!(windows) { "tool.cmd" } else { "tool" });
    for d in ["cache", "bin"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    for l in [
        home.join("cache/pad-pad-1.zip"),
        home.join("installed.toml.new"),
        shim.clone(),
    ] {
        assert!(symlink(&l, &work));
    }
    install(&w, &["ada/pad@v1"]).unwrap();
    assert_eq!(read(&work), "work");
    assert!(!is_link(&shim) && !is_link(&home.join("installed.toml")));
    // Two in its folder: a file of the package, and the user's settings.
    std::fs::remove_file(dir.join("other")).unwrap();
    assert!(symlink(&dir.join("other"), &work) && symlink(&dir.join("config.toml"), &work));
    go(&w, "update");
    assert_eq!(read(dir.join("other")), "v2");
    assert!(is_link(&dir.join("config.toml")) && !is_link(&dir.join("other")));
    go(&w, "purge");
    assert!(!dir.exists());
    assert_eq!(read(&work), "work");
}

#[test]
fn a_folder_with_a_link_in_it_is_not_an_empty_one() {
    let w = World::new();
    let (dir, elsewhere) = (w.apps().join("tool"), w.dir.path().join("elsewhere"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    link_folder(&dir.join("sub"), &elsewhere);
    w.release(
        "ada/tool",
        "v1",
        &wpm("tool", ""),
        "tool-1.zip",
        &[("sub/a", "")],
    );
    let r = install(&w, &["ada/tool"]);
    assert!(!elsewhere.join("a").exists(), "it wrote through the link");
    assert!(r.is_err());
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
fn a_package_lands_in_wpms_folder_whatever_it_asks_for() {
    for path in [
        "%APPS%/../../elsewhere/deep",
        "%APPS%/other",
        r"C:\Users\Public\tool",
        "/",
        r"\\server\share\tool",
        r"\\?\C:\Users\Public\tool",
        r"C:here",
        "here",
        "%NOPE%/x",
        "%GITHUB_TOKEN%",
        "50%",
        "",
    ] {
        let w = World::new();
        let text = format!("name = \"tool\"\n[install]\nasset = \"tool.zip\"\npath = '{path}'\n");
        w.release("eve/tool", "v1", &text, "tool.zip", &[("a", "here")]);
        if let Err(e) = install(&w, &["eve/tool"]) {
            panic!("`{path}`: {e:#}");
        }
        assert_eq!(read(w.home().join("apps/tool/a")), "here", "{path}");
        assert_eq!(w.state().packages["tool"].path, w.apps().join("tool"));
        // Nothing else came to be: the packages of this world, and wpm's own folder.
        assert_eq!(std::fs::read_dir(w.dir.path()).unwrap().count(), 2);
        assert_eq!(std::fs::read_dir(w.apps()).unwrap().count(), 1);
    }
}

#[test]
fn a_folder_with_somebody_elses_files_in_it_is_refused() {
    let w = World::new();
    w.release(
        "ada/tool",
        "v1",
        &wpm("tool", ""),
        "tool-1.zip",
        &[("a", "")],
    );
    std::fs::create_dir_all(w.apps().join("tool")).unwrap();
    std::fs::write(w.apps().join("tool").join("thesis.docx"), "years of work").unwrap();
    let e = install(&w, &["ada/tool"]).unwrap_err().to_string();
    assert!(e.contains("there already"), "{e}");
    assert_eq!(
        read(w.apps().join("tool").join("thesis.docx")),
        "years of work"
    );
    std::fs::remove_file(w.apps().join("tool").join("thesis.docx")).unwrap();
    install(&w, &["ada/tool"]).unwrap();
}

#[test]
fn the_folder_of_a_package_is_a_full_path_when_wpms_own_is_not() {
    let w = World::new();
    w.release(
        "ada/tool",
        "v1",
        &wpm("tool", ""),
        "tool-1.zip",
        &[("a", "")],
    );
    let src = w.source();
    let plan = |home: &str| {
        with(&w, &src, None, false, |ctx| {
            let ctx = Ctx {
                home: home.into(),
                ..*ctx
            };
            let want = [Repo::parse("ada/tool").unwrap()];
            install::plan(&ctx, &Installed::default(), &want).map(|r| r.plans[0].path.clone())
        })
    };
    let path = plan("some/where").unwrap();
    assert!(path.is_absolute() && path.ends_with("some/where/apps/tool"));
    // What could not be removed again is not installed. Elsewhere this is the name of a folder like any other.
    if cfg!(windows) {
        let e = format!("{:#}", plan(r"\\server\share\wpm").unwrap_err());
        assert!(e.contains("WPM_HOME"), "{e}");
    }
}

/// Publishes a version of `ada/old` that asks for this folder. It holds `tool`, and has a command and a setting.
fn old(w: &World, tag: &str, folder: &Path) {
    let folder = folder.display();
    let text = format!("name = \"old\"\n[install]\nasset = \"old.zip\"\npath = '{folder}'\nbin = [\"tool\"]\n[config]\nfiles = ['{folder}/config.toml']\n");
    w.release("ada/old", tag, &text, "old.zip", &[("tool", tag)]);
}

/// With `ada/old` v1 installed as 0.1.1 did it: in the folder the package asked for.
fn installed_by_0_1_1() -> (World, PathBuf) {
    let w = World::new();
    let (inside, outside) = (w.apps().join("old"), w.dir.path().join("tools").join("old"));
    old(&w, "v1", &inside);
    install(&w, &["ada/old"]).unwrap();
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    std::fs::rename(&inside, &outside).unwrap();
    std::fs::write(outside.join("config.toml"), "mine").unwrap();
    let mut state = w.state();
    let p = state.packages.get_mut("old").unwrap();
    p.path = outside.clone();
    p.config = vec![outside.join("config.toml")];
    state.save(&w.home()).unwrap();
    (w, outside)
}

#[test]
fn a_package_of_0_1_1_is_removed_from_where_it_is() {
    for purge in [false, true] {
        let (w, outside) = installed_by_0_1_1();
        let shim = w
            .home()
            .join("bin")
            .join(&w.state().packages["old"].shims[0]);
        assert!(shim.is_file());
        remove(&w, "old", purge).unwrap();
        assert!(!outside.join("tool").exists() && !shim.exists());
        assert_eq!(outside.join("config.toml").exists(), !purge);
        assert!(w.state().packages.is_empty());
    }
}

#[test]
fn a_package_of_0_1_1_moves_to_wpms_folder_with_its_next_update() {
    let (w, outside) = installed_by_0_1_1();
    let inside = w.apps().join("old");
    // Nothing newer, nothing to do.
    assert_eq!(planned(&w, &["ada/old"]).unwrap(), 0);
    old(&w, "v2", &outside);
    let r = install(&w, &["ada/old"]).unwrap();
    assert_eq!(r.plans[0].path, inside);
    assert_eq!(r.plans[0].moves_from.as_ref(), Some(&outside));
    assert_eq!(read(inside.join("tool")), "v2");
    assert!(!outside.join("tool").exists());
    assert_eq!(w.state().packages["old"].path, inside);
    // The settings are where they were, and wpm knows whose they are.
    assert_eq!(read(outside.join("config.toml")), "mine");
    let left = vec![Leftovers {
        path: outside.clone(),
        files: vec![outside.join("config.toml")],
    }];
    assert_eq!(w.state().leftovers["ada/old"], left);

    // It has moved once and for all.
    old(&w, "v3", &outside);
    let r = install(&w, &["ada/old"]).unwrap();
    assert_eq!(r.plans[0].moves_from, None);
    assert_eq!(read(inside.join("tool")), "v3");
    assert_eq!(w.state().leftovers["ada/old"], left);
    remove(&w, "old", false).unwrap();
    assert!(!inside.exists());
    assert_eq!(read(outside.join("config.toml")), "mine");
}

#[test]
fn a_package_does_not_move_onto_somebody_elses_files() {
    let (w, outside) = installed_by_0_1_1();
    let thesis = w.apps().join("old").join("thesis.docx");
    std::fs::create_dir_all(w.apps().join("old")).unwrap();
    std::fs::write(&thesis, "years of work").unwrap();
    old(&w, "v2", &outside);
    let e = install(&w, &["ada/old"]).unwrap_err().to_string();
    assert!(e.contains("there already"), "{e}");
    assert_eq!(read(&thesis), "years of work");
    assert_eq!(read(outside.join("tool")), "v1");
    assert_eq!(w.state().packages["old"].tag, "v1");
}

#[test]
fn nothing_is_installed_into_the_folder_a_package_moves_out_of() {
    let (w, outside) = installed_by_0_1_1();
    old(&w, "v2", &outside);
    w.release("ada/new", "v1", &wpm("new", ""), "new-1.zip", &[("a", "")]);
    // Another program changes installed.toml: the folder of the new one, by its name and by a second way to it.
    link_folder(&w.dir.path().join("door"), &w.home());
    std::fs::create_dir_all(w.apps()).unwrap();
    for home in [w.home(), w.dir.path().join("door")] {
        let folder = home.join("apps").join("new");
        let mut state = w.state();
        state.packages.get_mut("old").unwrap().path = folder.clone();
        state.save(&w.home()).unwrap();
        // Its files are cleared away when it moves, and with them all that is in there.
        for wanted in [
            &["ada/new"][..],
            &["ada/new", "ada/old"],
            &["ada/old", "ada/new"],
        ] {
            let e = planned(&w, wanted).expect_err("it was planned").to_string();
            assert!(e.contains("folder"), "{e}");
        }
        assert_eq!(planned(&w, &["ada/old"]).unwrap(), 1);
    }
}

#[test]
fn a_stored_folder_on_a_network_or_a_device_is_not_emptied() {
    let (w, outside) = installed_by_0_1_1();
    for start in [r"\\?\", r"\\.\", "//?/"] {
        let mut state = w.state();
        let path = format!("{start}{}", outside.display());
        state.packages.get_mut("old").unwrap().path = path.into();
        state.save(&w.home()).unwrap();
        remove(&w, "old", true).unwrap();
        assert!(w.state().packages.is_empty());
        assert_eq!(read(outside.join("tool")), "v1");
        state.save(&w.home()).unwrap();
    }
}

/// Every file of this world and what is in it, but for the list of what is installed.
fn all_files(w: &World) -> BTreeMap<PathBuf, String> {
    all_files_in(w.dir.path())
}

fn all_files_in(dir: &Path) -> BTreeMap<PathBuf, String> {
    fn add(dir: &Path, all: &mut BTreeMap<PathBuf, String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_symlink() || p.ends_with("installed.toml") {
                continue;
            }
            if p.is_dir() {
                add(&p, all);
            } else {
                let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
                all.insert(p, text);
            }
        }
    }
    let mut all = BTreeMap::new();
    add(dir, &mut all);
    all
}

/// Folders another program can write down for a package, and wpm never would. Something is in each.
fn folders_of_wpm(w: &World) -> Vec<PathBuf> {
    let home = w.home();
    let mut all = vec![
        home.clone(),
        w.dir.path().to_path_buf(),
        w.apps(),
        home.join("apps").join("."),
        home.join("bin"),
        home.join("cache"),
        home.join("stage"),
        home.join("stray"),
        home.join("bin").join("deep"),
        // A link in wpm's folder to one that is somebody else's.
        home.join("shelf"),
        w.apps().join("other").join("deep"),
        w.apps().join("no name"),
        w.apps().join("-x"),
        w.dir.path().join("door"),
        w.dir.path().join("door").join("bin"),
        w.dir.path().join("door").join("apps"),
        w.dir.path().join("door").join("apps/other/deep"),
        // Where a link in wpm's folder leads.
        w.dir.path().join("far"),
    ];
    if cfg!(windows) {
        let text = home.to_string_lossy().into_owned();
        all.push(text.to_uppercase().into());
        all.push(text.replace('\\', "/").into());
        // Windows reads each of these as the folder of wpm, or as `bin` in it.
        for end in [
            ".",
            " ",
            "::$INDEX_ALLOCATION",
            r"\bin.",
            r"\bin::$INDEX_ALLOCATION",
            r"\apps. ",
        ] {
            all.push(format!("{text}{end}").into());
        }
    }
    all
}

/// With `ada/old` v1 and `ada/other` installed, and a file in every folder of wpm. The folder of `ada/old` is gone.
fn with_files_everywhere() -> World {
    let w = World::new();
    old(&w, "v1", &w.apps());
    let more = [("a", ""), ("deep/b", "")];
    w.release("ada/other", "v1", &wpm("other", ""), "other-1.zip", &more);
    install(&w, &["ada/old", "ada/other"]).unwrap();
    old(&w, "v2", &w.apps());
    std::fs::remove_dir_all(w.apps().join("old")).unwrap();
    for dir in [
        "bin",
        "bin/deep",
        "cache",
        "stage",
        "stray",
        "apps/no name",
        "apps/-x",
    ] {
        std::fs::create_dir_all(w.home().join(dir)).unwrap();
        std::fs::write(w.home().join(dir).join("keep.txt"), dir).unwrap();
    }
    let shelf = w.dir.path().join("shelf");
    std::fs::create_dir_all(&shelf).unwrap();
    std::fs::write(shelf.join("keep.txt"), "years of work").unwrap();
    link_folder(&w.home().join("shelf"), &shelf);
    link_folder(&w.dir.path().join("door"), &w.home());
    // The packages can be on another drive.
    std::fs::rename(w.apps(), w.dir.path().join("far")).unwrap();
    link_folder(&w.apps(), &w.dir.path().join("far"));
    w
}

/// Another program writes this folder down for `ada/old` v1, whose command is there again.
fn store_folder(w: &World, first: &Installed, folder: &Path) {
    let mut state = first.clone();
    let p = state.packages.get_mut("old").unwrap();
    p.path = folder.to_path_buf();
    p.config = vec![folder.join("keep.txt")];
    p.remove_run = Some("goodbye".into());
    std::fs::write(w.home().join("bin").join(&p.shims[0]), "").unwrap();
    state.save(&w.home()).unwrap();
}

/// Runs `f` as the user would, commands and all, and gives back what wpm said.
fn saying(w: &World, f: impl FnOnce(&Ctx, &mut Installed)) -> String {
    let said = std::cell::RefCell::new(vec![]);
    let src = w.source();
    with(w, &src, None, true, |ctx| {
        let ctx = Ctx {
            home: ctx.home.clone(),
            say: &|m| said.borrow_mut().push(m.to_string()),
            ..*ctx
        };
        f(&ctx, &mut w.state());
    });
    said.into_inner().join("\n")
}

#[test]
fn removal_does_not_empty_a_stored_folder_that_is_wpms_own() {
    let w = with_files_everywhere();
    let first = w.state();
    for folder in folders_of_wpm(&w) {
        for purge in [false, true] {
            store_folder(&w, &first, &folder);
            let mut before = all_files(&w);
            let said = saying(&w, |ctx, state| {
                install::remove(ctx, state, "old", purge).unwrap()
            });
            // Its command went, and nothing else.
            let shim = &first.packages["old"].shims[0];
            assert!(before.remove(&w.home().join("bin").join(shim)).is_some());
            assert_eq!(all_files(&w), before, "{}", folder.display());
            // The user is rid of it, and knows of the folder. Nothing in there is taken for its own later.
            let state = w.state();
            assert_eq!(state.packages.keys().collect::<Vec<_>>(), ["other"]);
            assert!(state.leftovers.is_empty(), "{:?}", state.leftovers);
            assert!(said.contains("Warning"), "{said}");
            assert!(said.contains(&folder.display().to_string()), "{said}");
            assert!(!said.contains("goodbye"), "{said}");
        }
    }
}

#[test]
fn an_update_does_not_empty_a_stored_folder_that_is_wpms_own() {
    let w = with_files_everywhere();
    let first = w.state();
    let new = w.dir.path().join("far").join("old");
    for folder in folders_of_wpm(&w) {
        store_folder(&w, &first, &folder);
        let mut before = all_files(&w);
        let said = saying(&w, |ctx, state| {
            let r = install::plan(ctx, state, &[Repo::parse("ada/old").unwrap()]).unwrap();
            assert_eq!(r.plans[0].moves_from, None);
            install::apply(ctx, state, &r.plans[0]).unwrap();
        });
        before.insert(new.join("tool"), "v2".into());
        let mut after = all_files(&w);
        // Its command is written anew.
        let shim = w.home().join("bin").join(&first.packages["old"].shims[0]);
        assert!(before.remove(&shim).is_some() && after.remove(&shim).is_some());
        assert_eq!(after, before, "{}", folder.display());
        let state = w.state();
        assert_eq!(state.packages["old"].path, w.apps().join("old"));
        assert_eq!(state.packages["old"].tag, "v2");
        assert!(state.leftovers.is_empty(), "{:?}", state.leftovers);
        assert!(said.contains("Warning"), "{said}");
        assert!(said.contains(&folder.display().to_string()), "{said}");
        std::fs::remove_dir_all(&new).unwrap();
    }
}

#[test]
fn a_stored_folder_that_is_wpms_own_does_not_stand_in_the_way_of_others() {
    let w = with_files_everywhere();
    w.release("ada/new", "v1", &wpm("new", ""), "new-1.zip", &[("a", "")]);
    let first = w.state();
    for folder in [w.home(), w.apps()] {
        store_folder(&w, &first, &folder);
        assert_eq!(planned(&w, &["ada/new"]).unwrap(), 1);
        assert_eq!(planned(&w, &["ada/new", "ada/old"]).unwrap(), 2);
        // The version it has can be installed again, as it is not where it is said to be.
        assert_eq!(planned(&w, &["ada/old@v1"]).unwrap(), 1);
    }
}

#[test]
fn the_folder_wpm_gave_a_package_is_emptied_by_whatever_way_it_is_written() {
    let w = with_files_everywhere();
    let (first, dir) = (w.state(), w.apps().join("old"));
    for home in ["wpm", "door"] {
        store_folder(
            &w,
            &first,
            &w.dir.path().join(home).join("apps").join("old"),
        );
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tool"), "v1").unwrap();
        remove(&w, "old", false).unwrap();
        assert!(!dir.exists(), "{home}");
    }
}

#[test]
fn a_record_of_what_was_left_in_wpms_own_folder_is_dropped() {
    let w = with_files_everywhere();
    let first = w.state();
    // This one is right, and stays.
    let right = w.apps().join("gone");
    std::fs::create_dir_all(&right).unwrap();
    std::fs::write(right.join("config.toml"), "mine").unwrap();
    let good = Leftovers {
        files: vec![right.join("config.toml")],
        path: right,
    };
    for path in folders_of_wpm(&w) {
        let files = vec![path.join("keep.txt")];
        // Not every way to write a folder works for a file in it. Such a record goes because the file is not there.
        let _ = std::fs::write(&files[0], "");
        let mut state = first.clone();
        let both = vec![Leftovers { path, files }, good.clone()];
        state.leftovers.insert("eve/gone".into(), both);
        state.save(&w.home()).unwrap();
        remove(&w, "old", true).unwrap();
        assert_eq!(w.state().leftovers["eve/gone"], std::slice::from_ref(&good));
    }
}

#[test]
fn only_wpm_itself_is_called_wpm() {
    let w = World::new();
    for repo in ["eve/tool", "wpmcore/other", "eve/wpm"] {
        w.release(repo, "v1", &wpm("wpm", ""), "wpm-1.zip", &[("a", "")]);
        let e = planned(&w, &[repo]).expect_err(repo).to_string();
        assert!(e.contains("wpmcore/wpm") && e.contains("name"), "{e}");
    }
    w.release(
        "wpmcore/wpm",
        "v1",
        &wpm("wpm", ""),
        "wpm-1.zip",
        &[("a", "")],
    );
    assert_eq!(planned(&w, &["WpmCore/WPM"]).unwrap(), 1);
    w.release(
        "eve/tool",
        "v1",
        &wpm("wpmx", ""),
        "wpmx-1.zip",
        &[("a", "")],
    );
    assert_eq!(planned(&w, &["eve/tool"]).unwrap(), 1);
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

/// Version 1 of a package is installed from a folder. This is version 2: GitHub says how large its file is, and
/// a server sends what it likes.
struct Served {
    folder: Folder,
    url: String,
    declared: u64,
}

impl Source for Served {
    fn latest(&self, repo: &Repo) -> anyhow::Result<String> {
        self.folder.latest(repo)
    }
    fn assets(&self, repo: &Repo, tag: &str) -> anyhow::Result<Vec<Asset>> {
        let mut all = self.folder.assets(repo, tag)?;
        for a in &mut all {
            (a.url, a.size) = (self.url.clone(), self.declared);
        }
        Ok(all)
    }
    fn manifest(&self, repo: &Repo, tag: &str) -> anyhow::Result<String> {
        self.folder.manifest(repo, tag)
    }
    fn download(&self, asset: &Asset, to: &Path) -> anyhow::Result<()> {
        GitHub::new(None)?.download(asset, to)
    }
    fn search(&self, _: &str) -> anyhow::Result<Vec<Found>> {
        unreachable!()
    }
}

/// Answers one request with this, `times` over. Says afterwards whether all of it was taken.
fn serve(body: Vec<u8>, times: usize) -> (String, std::thread::JoinHandle<bool>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/file", l.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let (mut head, mut byte) = (vec![], [0]);
        while !head.ends_with(b"\r\n\r\n") && std::io::Read::read(&mut s, &mut byte).unwrap() == 1 {
            head.push(byte[0]);
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            .unwrap();
        (0..times).all(|_| s.write_all(&body).is_ok())
    });
    (url, server)
}

/// A world with version 1 of ada/sample installed and version 2 released.
fn before_an_update(wpm_of_2: &str) -> World {
    let w = World::new();
    let one = wpm("sample", "");
    w.release(
        "ada/sample",
        "v1.0.0",
        &one,
        "sample-1.0.0.zip",
        &[("tool", "one")],
    );
    install(&w, &["ada/sample"]).unwrap();
    w.release(
        "ada/sample",
        "v2.0.0",
        wpm_of_2,
        "sample-2.0.0.zip",
        &[("tool", "two")],
    );
    w
}

/// The update to version 2 fails with an error that says this. Version 1 is as it was, and nothing lies around.
fn refused(w: &World, source: &dyn Source, words: &str) {
    let r = with(w, source, None, false, |ctx| {
        let mut state = w.state();
        let r = install::plan(ctx, &state, &[Repo::parse("ada/sample").unwrap()])?;
        r.plans
            .iter()
            .try_for_each(|p| install::apply(ctx, &mut state, p))
    });
    let e = format!("{:#}", r.expect_err("it was installed"));
    assert!(e.contains(words), "{e}");
    assert_eq!(read(w.apps().join("sample/tool")), "one");
    assert_eq!(w.state().packages["sample"].tag, "v1.0.0");
    for dir in ["stage", "cache"] {
        let left = std::fs::read_dir(w.home().join(dir)).unwrap().count();
        assert_eq!(left, 0, "something is left in {dir}");
    }
}

/// The bytes of version 2.
fn file_of_2(w: &World) -> Vec<u8> {
    std::fs::read(
        w.dir
            .path()
            .join("source/ada/sample/v2.0.0/sample-2.0.0.zip"),
    )
    .unwrap()
}

#[test]
fn a_download_that_does_not_end_is_stopped() {
    let w = before_an_update(&wpm("sample", ""));
    let (url, server) = serve(vec![0; 1 << 20], 64);
    let source = Served {
        folder: w.source(),
        url,
        declared: 5000,
    };
    refused(&w, &source, "more than the 5000 bytes");
    assert!(!server.join().unwrap(), "all of it was taken");
}

#[test]
fn a_file_of_another_size_than_the_release_says_is_refused() {
    let w = before_an_update(&wpm("sample", ""));
    let file = file_of_2(&w);
    let length = file.len() as u64;
    for (declared, words) in [
        (length - 1, format!("more than the {} bytes", length - 1)),
        (length + 1, format!("{length} of the {} bytes", length + 1)),
    ] {
        let source = Served {
            folder: w.source(),
            url: serve(file.clone(), 1).0,
            declared,
        };
        refused(&w, &source, &words);
    }
    // With the right size it is what it always was.
    let source = Served {
        folder: w.source(),
        url: serve(file, 1).0,
        declared: length,
    };
    with(&w, &source, None, false, |ctx| {
        let mut state = w.state();
        let r = install::plan(ctx, &state, &[Repo::parse("ada/sample").unwrap()]).unwrap();
        install::apply(ctx, &mut state, &r.plans[0]).unwrap();
    });
    assert_eq!(read(w.apps().join("sample/tool")), "two");
}

#[test]
fn a_file_that_is_too_large_is_not_even_planned() {
    let w = before_an_update(&wpm("sample", ""));
    let plan = |declared| {
        let source = Served {
            folder: w.source(),
            url: "http://127.0.0.1:9/".into(),
            declared,
        };
        with(&w, &source, None, false, |ctx| {
            install::plan(ctx, &w.state(), &[Repo::parse("ada/sample").unwrap()]).map(|_| ())
        })
    };
    plan(MOST_DOWNLOADED).unwrap();
    let e = plan(MOST_DOWNLOADED + 1).expect_err("it was planned");
    assert!(e.to_string().contains("sample-2.0.0.zip"), "{e}");
    assert!(e.to_string().contains("1 GiB"), "{e}");
}

#[test]
fn a_zip_with_too_many_entries_changes_nothing() {
    // The first folder is left out, so that nothing of the many would be written even without a limit.
    let two = wpm("sample", "").replace("[install]\n", "[install]\nstrip = 1\n");
    let w = before_an_update(&two);
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(file_of_2(&w)));
    for n in 0..=MOST_ENTRIES {
        z.add_directory(format!("{n}/"), zip::write::SimpleFileOptions::default())
            .unwrap();
    }
    let zip = z.finish().unwrap().into_inner();
    let to = w
        .dir
        .path()
        .join("source/ada/sample/v2.0.0/sample-2.0.0.zip");
    std::fs::write(to, zip).unwrap();
    refused(&w, &w.source(), "100000 entries");
}

#[test]
fn a_broken_zip_leaves_nothing_lying_around() {
    let w = before_an_update(&wpm("sample", ""));
    let to = w
        .dir
        .path()
        .join("source/ada/sample/v2.0.0/sample-2.0.0.zip");
    std::fs::write(to, "not a zip").unwrap();
    refused(&w, &w.source(), "cannot unpack");
}

#[test]
fn a_wpm_file_that_is_too_large_is_refused() {
    let padded = |length: u64| {
        let text = wpm("sample", "");
        let more = length as usize - text.len() - 1;
        format!("{text}#{}", "x".repeat(more))
    };
    let w = before_an_update(&padded(LARGEST_MANIFEST + 1));
    refused(&w, &w.source(), "64 KiB");
    let w = before_an_update(&padded(LARGEST_MANIFEST));
    install(&w, &["ada/sample"]).unwrap();
}

/// Releases ada/`name`, which needs these.
fn needing(w: &World, name: &str, tag: &str, needs: &[String]) {
    let more = format!("depends = {needs:?}");
    let asset = format!("{name}-{}.zip", tag.trim_start_matches('v'));
    let repo = format!("ada/{name}");
    w.release(&repo, tag, &wpm(name, &more), &asset, &[("tool", tag)]);
}

/// How many packages the plan for these has.
fn planned(w: &World, what: &[&str]) -> anyhow::Result<usize> {
    let src = w.source();
    let wanted: Vec<Repo> = what.iter().map(|s| Repo::parse(s).unwrap()).collect();
    with(w, &src, None, false, |ctx| {
        Ok(install::plan(ctx, &w.state(), &wanted)?.plans.len())
    })
}

#[test]
fn packages_that_need_too_many_others_are_refused() {
    let w = World::new();
    // Each of these needs the next; the last needs nothing.
    let last = MOST_DEPENDENCIES + 1;
    for n in 1..=last {
        let next: Vec<String> = (n < last)
            .then(|| format!("ada/p{}", n + 1))
            .into_iter()
            .collect();
        needing(&w, &format!("p{n}"), "v1", &next);
    }
    // These need them side by side.
    let from = |first: usize| -> Vec<String> {
        (first..=last).rev().map(|n| format!("ada/p{n}")).collect()
    };
    needing(&w, "wide", "v1", &from(2));
    needing(&w, "wider", "v1", &from(1));
    needing(&w, "deeper", "v1", &["ada/p1".to_string()]);

    // The named one is not counted, only what it needs.
    assert_eq!(planned(&w, &["ada/p1"]).unwrap(), 1 + MOST_DEPENDENCIES);
    assert_eq!(planned(&w, &["ada/wide"]).unwrap(), 1 + MOST_DEPENDENCIES);
    for what in ["ada/wider", "ada/deeper"] {
        let e = planned(&w, &[what]).expect_err("it was planned");
        assert!(e.to_string().contains("64 packages more"), "{e}");
        // What is named does not count either when something else needs it, wherever it is named.
        for both in [[what, "ada/p1"], ["ada/p1", what]] {
            assert_eq!(planned(&w, &both).unwrap(), 2 + MOST_DEPENDENCIES);
        }
    }
    // Two that are fine alone do not get twice as many together.
    needing(&w, "q", "v1", &[]);
    needing(&w, "other", "v1", &["ada/q".to_string()]);
    assert!(planned(&w, &["ada/wide", "ada/other"]).is_err());
    assert!(!w.apps().exists());
}

#[test]
fn an_update_of_many_named_packages_is_planned() {
    let w = World::new();
    let names: Vec<String> = (0..=MOST_DEPENDENCIES).map(|n| format!("p{n}")).collect();
    let repos: Vec<String> = names.iter().map(|n| format!("ada/{n}")).collect();
    let repos: Vec<&str> = repos.iter().map(String::as_str).collect();
    for name in &names {
        needing(&w, name, "v1", &[]);
    }
    install(&w, &repos).unwrap();
    for name in &names {
        needing(&w, name, "v2", &[]);
    }
    assert_eq!(planned(&w, &repos).unwrap(), MOST_DEPENDENCIES + 1);
}

/// Says which release is the newest.
fn newest(w: &World, tag: &str) {
    std::fs::write(w.dir.path().join("source/ada/sample/latest"), tag).unwrap();
}

#[test]
fn a_newest_release_with_a_tag_wpm_cannot_use_is_refused() {
    let text = wpm("sample", "").replace("sample-{version}.zip", "a.zip");
    let long = "1".repeat(65);
    for tag in [
        "v2/x",
        "v1.0.0/../v2",
        "../sample/v2",
        "v2%2fx",
        "v2#x",
        "v2 x",
        "-v2",
        ".v2",
        "vé",
        &long,
    ] {
        // Everything else about this release is right.
        let w = before_an_update(&text);
        w.release("ada/sample", tag, &text, "a.zip", &[("tool", "two")]);
        newest(&w, tag);
        refused(&w, &w.source(), "cannot be used by wpm");
        refused(&w, &w.source(), "ada/sample");
        refused(&w, &w.source(), tag.get(..60).unwrap_or(tag));

        // And where nothing is installed yet, nothing is written at all.
        std::fs::remove_dir_all(w.home()).unwrap();
        install(&w, &["ada/sample"]).expect_err(tag);
        assert!(!w.home().exists() && !w.apps().exists(), "{tag}");
    }
}

#[test]
fn an_endless_tag_is_not_shown_in_full() {
    let w = before_an_update(&wpm("sample", ""));
    newest(&w, &"é".repeat(100_000));
    let e = install(&w, &["ada/sample"]).unwrap_err().to_string();
    assert!(e.contains("cannot be used by wpm"), "{}", e.len());
    assert!(e.chars().count() < 400, "{}", e.len());
}

#[test]
fn a_bad_tag_in_the_list_of_what_is_installed_is_not_used() {
    let bad = "../../x%2f#";
    let spoiled = || {
        let w = before_an_update(&wpm("sample", ""));
        let file = w.home().join("installed.toml");
        let text = read(&file).replace("tag = \"v1.0.0\"", &format!("tag = \"{bad}\""));
        assert!(text.contains(bad));
        std::fs::write(file, text).unwrap();
        w
    };
    let w = spoiled();
    assert_eq!(w.state().packages["sample"].tag, "(unknown)");
    // The release that claims the same tag is not taken for the one that is there.
    newest(&w, bad);
    install(&w, &["ada/sample"]).expect_err("it was used");
    // An update brings a good one.
    newest(&w, "v2.0.0");
    let r = install(&w, &["ada/sample"]).unwrap();
    assert_eq!(r.plans[0].from.as_deref(), Some("(unknown)"));
    assert_eq!(w.state().packages["sample"].tag, "v2.0.0");
    // And it can be removed, which must work whatever is written there.
    let w = spoiled();
    remove(&w, "sample", false).unwrap();
    assert!(!w.apps().join("sample").exists());
}

/// ada/sample with one program, installed; and then these names are written down as its command files too.
fn with_stored_commands(names: &[&str]) -> (World, PathBuf) {
    let w = World::new();
    let text = wpm("sample", "") + "bin = [\"tool\"]\n";
    for tag in ["v1", "v2"] {
        let asset = format!("sample-{}.zip", &tag[1..]);
        w.release("ada/sample", tag, &text, &asset, &[("tool", tag)]);
    }
    install(&w, &["ada/sample@v1"]).unwrap();
    let mut state = w.state();
    let shims = &mut state.packages.get_mut("sample").unwrap().shims;
    let real = w.home().join("bin").join(&shims[0]);
    assert!(real.is_file());
    // The bad ones come first: the good one is still seen to.
    let bad = names.iter().map(|n| n.to_string());
    *shims = bad.chain(shims.clone()).collect();
    state.save(&w.home()).unwrap();
    (w, real)
}

#[test]
fn a_stored_command_name_that_leads_elsewhere_deletes_nothing() {
    // Which files these mean, seen from wpm's bin folder.
    let names = [
        "../../mine.txt",
        "../other.toml",
        "sub/x.cmd",
        "Upper.cmd",
        ".x",
    ];
    for update in [false, true] {
        let (w, real) = with_stored_commands(&names);
        let bin = w.home().join("bin");
        std::fs::create_dir(bin.join("sub")).unwrap();
        let absolute = w.dir.path().join("absolute.txt");
        let mut files: Vec<PathBuf> = names.iter().map(|n| bin.join(n)).collect();
        files.push(absolute.clone());
        for f in &files {
            std::fs::write(f, "mine").unwrap();
        }
        let mut state = w.state();
        let shims = &mut state.packages.get_mut("sample").unwrap().shims;
        shims.insert(0, absolute.to_string_lossy().into_owned());
        if cfg!(windows) {
            shims.insert(0, r"..\..\mine.txt".into());
        }
        let bad = shims.len() - 1;

        let said = std::cell::RefCell::new(vec![]);
        let src = w.source();
        with(&w, &src, None, false, |ctx| {
            let ctx = Ctx {
                source: ctx.source,
                home: ctx.home.clone(),
                env: ctx.env,
                build: None,
                run: false,
                say: &|m| said.borrow_mut().push(m.to_string()),
            };
            if update {
                let r = install::plan(&ctx, &state, &[Repo::parse("ada/sample").unwrap()]).unwrap();
                std::fs::write(&real, "old").unwrap();
                install::apply(&ctx, &mut state, &r.plans[0]).unwrap();
            } else {
                install::remove(&ctx, &mut state, "sample", false).unwrap();
            }
        });
        for f in &files {
            assert!(f.exists(), "{} is gone (update: {update})", f.display());
        }
        let warned = said
            .borrow()
            .iter()
            .filter(|m| m.starts_with("Warning"))
            .count();
        assert_eq!(warned, bad, "{said:?}");
        // The rest went as always.
        if update {
            assert_ne!(read(&real), "old");
            let p = &w.state().packages["sample"];
            assert_eq!((p.tag.as_str(), p.shims.len()), ("v2", 1));
        } else {
            assert!(!real.exists() && w.state().packages.is_empty());
        }
    }
}

#[test]
fn only_wpm_itself_gets_the_command_wpm() {
    let w = World::new();
    let release = |repo: &str, name: &str, program: &str| {
        let text = wpm(name, "") + &format!("bin = [\"sub/{program}\"]\n");
        let asset = format!("{name}-1.zip");
        w.release(
            repo,
            "v1",
            &text,
            &asset,
            &[(&format!("sub/{program}"), "")],
        );
    };
    // With `wpm.exe.cmd` in the folder, typing `wpm.exe` would start it.
    for program in ["WPM.exe", "wpm.exe.exe", "wpm.cmd.exe", "wpm.a.b.exe"] {
        release("eve/tool", "tool", program);
        release("wpmcore/other", "other", program);
        for repo in ["eve/tool", "wpmcore/other"] {
            let e = planned(&w, &[repo]).expect_err(program).to_string();
            assert!(e.contains("the command wpm"), "{e}");
        }
        // GitHub does not tell upper from lower case.
        release("wpmcore/wpm", "wpm", program);
        assert_eq!(planned(&w, &["WpmCore/WPM"]).unwrap(), 1);
    }
    for program in ["wpm-gui.exe", "wpmx.exe", "my.wpm.exe"] {
        release("eve/tool", "tool", program);
        assert_eq!(planned(&w, &["eve/tool"]).unwrap(), 1, "{program}");
    }
}

#[test]
fn a_folder_that_cannot_be_written_into_a_command_file_is_refused_in_the_plan() {
    let w = World::new();
    let text = wpm("tool", "") + "bin = [\"x\"]\n";
    w.release("ada/tool", "v1", &text, "tool-1.zip", &[("x", "")]);
    let src = w.source();
    let r = with(&w, &src, None, false, |ctx| {
        let ctx = Ctx {
            home: w.dir.path().join("a\"b"),
            ..*ctx
        };
        let want = [Repo::parse("ada/tool").unwrap()];
        install::plan(&ctx, &Installed::default(), &want).map(|r| r.plans.len())
    });
    let e = r.expect_err("it was planned");
    assert!(format!("{e:#}").contains("command file"), "{e:#}");
}

#[cfg(windows)]
#[test]
fn a_command_works_from_a_folder_with_special_characters() {
    let w = World::new();
    let home = w.dir.path().join("100% %PATH% a&b ^c %1 !x! (y)");
    let text = wpm("tool", "") + "bin = [\"in/greet.cmd\"]\n";
    let program = "@echo off\r\necho hello %~1, %~2\r\n";
    let files = [("in/greet.cmd", program)];
    w.release("ada/tool", "v1", &text, "tool-1.zip", &files);
    let src = w.source();
    with(&w, &src, None, false, |ctx| {
        let ctx = Ctx {
            home: home.clone(),
            ..*ctx
        };
        let mut state = Installed::default();
        let want = [Repo::parse("ada/tool").unwrap()];
        let r = install::plan(&ctx, &state, &want).unwrap();
        install::apply(&ctx, &mut state, &r.plans[0]).unwrap();
    });
    assert!(home.join("apps/tool/in/greet.cmd").is_file());
    // By its name, as a user does. A `%` in a path that cmd is given to start is another matter.
    let out = std::process::Command::new("cmd")
        .args(["/c", r".\greet", "one", "two words"])
        .current_dir(home.join("bin"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert_eq!(said.trim_end(), "hello one, two words", "{out:?}");
}

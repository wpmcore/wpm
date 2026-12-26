//! Whole runs against a folder of packages: no network, a made-up computer in a temporary folder.
use std::io::Write;
use std::path::{Path, PathBuf};
use wpm_core::install::{self, Ctx, Resolved};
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

/// A package that wants the folder `sample` and says that `config.toml` in it is its settings file.
fn wants_sample(name: &str) -> String {
    format!("name = \"{name}\"\n[install]\nasset = \"{name}.zip\"\npath = \"%APPS%/sample\"\n[config]\nfiles = [\"%APPS%/sample/config.toml\"]\n")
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
    // Neither under its own name nor under the same one.
    for name in ["cuckoo", "sample"] {
        let repo = format!("eve/{name}");
        w.release(
            &repo,
            "v1",
            &wants_sample(name),
            &format!("{name}.zip"),
            &files,
        );
        assert!(install(&w, &[&repo]).is_err(), "{repo} was let in");
        assert!(!dir.join("a").exists() && w.state().packages.is_empty());
    }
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

/// Publishes a version of `ada/mover` that goes into this folder and has its settings there.
fn mover(w: &World, tag: &str, folder: &str) {
    let text = format!("name = \"mover\"\n[install]\nasset = \"mover.zip\"\npath = \"%APPS%/{folder}\"\n[config]\nfiles = [\"%APPS%/{folder}/config.toml\"]\n");
    let files = [("a", tag), ("config.toml", "default")];
    w.release("ada/mover", tag, &text, "mover.zip", &files);
}

#[test]
fn a_package_that_moved_to_another_folder_can_move_back() {
    let w = World::new();
    mover(&w, "v1", "here");
    mover(&w, "v2", "there");
    let (here, there) = (w.apps().join("here"), w.apps().join("there"));
    install(&w, &["ada/mover@v1"]).unwrap();
    std::fs::write(here.join("config.toml"), "mine").unwrap();
    install(&w, &["ada/mover@v2"]).unwrap();
    assert!(!here.join("a").exists());
    // Back and forth: the settings of each folder are still the user's.
    std::fs::write(there.join("config.toml"), "mine too").unwrap();
    install(&w, &["ada/mover@v1"]).unwrap();
    assert_eq!(read(here.join("a")), "v1");
    assert_eq!(read(here.join("config.toml")), "mine");
    install(&w, &["ada/mover@v2"]).unwrap();
    assert_eq!(read(there.join("config.toml")), "mine too");
}

#[test]
fn a_package_that_moved_can_move_back_after_more_updates() {
    let w = World::new();
    mover(&w, "v1", "here");
    mover(&w, "v2", "there");
    mover(&w, "v3", "there");
    for tag in ["v1", "v2", "v3"] {
        install(&w, &[&format!("ada/mover@{tag}")]).unwrap();
    }
    install(&w, &["ada/mover@v1"]).unwrap();
    // Nor does removing it from one folder forget the other.
    remove(&w, "mover", false).unwrap();
    install(&w, &["ada/mover@v3"]).unwrap();
    remove(&w, "mover", true).unwrap();
    install(&w, &["ada/mover@v1"]).unwrap();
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
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([link, to])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success());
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

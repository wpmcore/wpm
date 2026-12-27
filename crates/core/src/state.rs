//! What is installed. One file in wpm's folder; everything `remove` and `update` need is in it,
//! so that they work without asking GitHub.
use crate::links;
use crate::manifest::{is_tag, toml_error};
use crate::paths::{self, Settings};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Stands for a tag that cannot be right. Not a tag itself, so no release is ever taken for this one.
const UNKNOWN_TAG: &str = "(unknown)";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Installed {
    #[serde(default)]
    pub packages: BTreeMap<String, Package>,
    /// What packages left behind when they were removed or moved to another folder, by the repository they
    /// came from: `owner/repo` in lower case. One entry for each folder.
    /// Not in the files of wpm 0.1.1 and older.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub leftovers: BTreeMap<String, Vec<Leftovers>>,
}

/// The user's settings that stayed when a package went from a folder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Leftovers {
    /// The folder the package was in.
    pub path: PathBuf,
    /// The files that are still in it, as full paths.
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Package {
    /// `owner/repo`, in lower case.
    pub repo: String,
    /// `(unknown)` when what was written down is not a tag wpm can use.
    pub tag: String,
    pub asset: String,
    /// Of the file that was installed.
    pub sha256: String,
    pub path: PathBuf,
    #[serde(default)]
    pub description: String,
    /// The commands it was given, as files in wpm's `bin` folder.
    #[serde(default)]
    pub shims: Vec<String>,
    /// The user's settings, with the variables filled in.
    #[serde(default)]
    pub config: Vec<PathBuf>,
    /// What to run before its files go, with the variables still in it.
    #[serde(default)]
    pub remove_run: Option<String>,
    #[serde(default)]
    pub provides: Vec<String>,
    /// The packages it needs, as `owner/repo` in lower case.
    #[serde(default)]
    pub depends: Vec<String>,
}

impl Installed {
    fn file(home: &Path) -> PathBuf {
        home.join("installed.toml")
    }
    pub fn load(home: &Path) -> Result<Installed> {
        let f = Self::file(home);
        let mut all: Installed = match std::fs::read_to_string(&f) {
            Ok(t) => toml::from_str(&t)
                .map_err(|e| toml_error(&t, &e))
                .with_context(|| format!("{} is damaged; nothing was changed", f.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Installed::default(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", f.display())),
        };
        // Not an error: wpm 0.1.1 took tags that are refused now, and those packages must stay removable.
        for p in all.packages.values_mut().filter(|p| !is_tag(&p.tag)) {
            p.tag = UNKNOWN_TAG.into();
        }
        // wpm 0.1.1 wrote a settings file down as the package named it. A path that is not a full one matches no
        // file, and settings that are said to be kept would be deleted.
        for p in all.packages.values_mut() {
            for file in &mut p.config {
                if let Ok(Settings::Beside(f)) = paths::settings(&file.to_string_lossy()) {
                    *file = p.path.join(f);
                }
            }
        }
        Ok(all)
    }
    /// Written next to the old file and then put in its place, so that a crash leaves one of the two whole.
    pub fn save(&self, home: &Path) -> Result<()> {
        std::fs::create_dir_all(home)
            .with_context(|| format!("cannot create {}", home.display()))?;
        let (f, new) = (Self::file(home), home.join("installed.toml.new"));
        links::unlink(&new).with_context(|| format!("cannot write {}", new.display()))?;
        std::fs::write(&new, toml::to_string_pretty(self)?)
            .with_context(|| format!("cannot write {}", new.display()))?;
        std::fs::rename(&new, &f).with_context(|| format!("cannot write {}", f.display()))?;
        Ok(())
    }
    /// The installed package that comes from this repository.
    pub fn from_repo(&self, repo: &str) -> Option<(&String, &Package)> {
        self.packages.iter().find(|(_, p)| p.repo == repo)
    }
    /// The names of the packages that need this one.
    pub fn needed_by(&self, name: &str) -> Vec<String> {
        let Some(me) = self.packages.get(name) else {
            return vec![];
        };
        self.packages
            .iter()
            .filter(|(n, p)| n.as_str() != name && p.depends.contains(&me.repo))
            .map(|(n, _)| n.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(repo: &str, depends: &[&str]) -> Package {
        Package {
            repo: repo.into(),
            tag: "v1".into(),
            asset: "a.zip".into(),
            sha256: "00".into(),
            path: "/x/y".into(),
            description: String::new(),
            shims: vec![],
            config: vec![],
            remove_run: Some("a.exe --quit".into()),
            provides: vec!["taskbar".into()],
            depends: depends.iter().map(|d| d.to_string()).collect(),
        }
    }

    #[test]
    fn round_trip_and_first_run() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Installed::load(dir.path()).unwrap(), Installed::default());
        let mut i = Installed::default();
        i.packages.insert("a".into(), package("o/a", &[]));
        i.save(dir.path()).unwrap();
        assert_eq!(Installed::load(dir.path()).unwrap(), i);
    }

    #[test]
    fn a_file_from_before_leftovers_were_recorded_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        // As wpm 0.1.1 writes it.
        let old = r#"[packages.sample]
repo = "ada/sample"
tag = "v1.0.0"
asset = "sample-1.0.0.zip"
sha256 = "00"
path = '/apps/sample'
description = "A taskbar"
shims = ["sample.cmd"]
config = ['/apps/sample/config.toml']
remove_run = "sample.exe --quit"
provides = ["taskbar"]
depends = []
"#;
        std::fs::write(dir.path().join("installed.toml"), old).unwrap();
        let i = Installed::load(dir.path()).unwrap();
        assert_eq!(i.packages["sample"].repo, "ada/sample");
        assert!(i.leftovers.is_empty());
    }

    #[test]
    fn a_damaged_file_is_not_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("installed.toml"), "packages = 3").unwrap();
        assert!(Installed::load(dir.path()).is_err());
    }

    #[test]
    fn who_needs_whom() {
        let mut i = Installed::default();
        i.packages.insert("base".into(), package("o/base", &[]));
        i.packages
            .insert("theme".into(), package("o/theme", &["o/base"]));
        assert_eq!(i.needed_by("base"), ["theme"]);
        assert!(i.needed_by("theme").is_empty());
        assert_eq!(i.from_repo("o/theme").unwrap().0, "theme");
    }
}

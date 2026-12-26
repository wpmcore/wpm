//! Where packages come from. GitHub is one answer; a folder on disk is another, for trying a
//! package out before it is released and for tests.
use crate::manifest::{Repo, FILE};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// One file of a release.
#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// The sha256 the host vouches for, in hex, if it gives one.
    pub sha256: Option<String>,
}

/// A repository found by searching.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub repo: String,
    pub description: String,
    pub stars: u64,
}

pub trait Source {
    /// The tag of the newest release.
    fn latest(&self, repo: &Repo) -> Result<String>;
    /// The files of the release with this tag.
    fn assets(&self, repo: &Repo, tag: &str) -> Result<Vec<Asset>>;
    /// The text of the `.wpm` file as it was at this tag.
    fn manifest(&self, repo: &Repo, tag: &str) -> Result<String>;
    fn download(&self, asset: &Asset, to: &Path) -> Result<()>;
    fn search(&self, words: &str) -> Result<Vec<Found>>;
}

/// Packages in a folder: `<root>/<owner>/<repo>/<tag>/` holds the `.wpm` file and the files of
/// that release. A file called `latest` next to the tags names the newest; without it the
/// last one in order of name is.
pub struct Folder(pub PathBuf);

impl Folder {
    fn repo(&self, r: &Repo) -> PathBuf {
        self.0
            .join(r.owner.to_lowercase())
            .join(r.name.to_lowercase())
    }
}

impl Source for Folder {
    fn latest(&self, repo: &Repo) -> Result<String> {
        let dir = self.repo(repo);
        if let Ok(t) = std::fs::read_to_string(dir.join("latest")) {
            return Ok(t.trim().to_string());
        }
        let mut tags: Vec<String> = std::fs::read_dir(&dir)
            .with_context(|| format!("{repo}: no such package in {}", self.0.display()))?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        tags.sort();
        tags.pop()
            .with_context(|| format!("{repo} has no releases"))
    }
    fn assets(&self, repo: &Repo, tag: &str) -> Result<Vec<Asset>> {
        let dir = self.repo(repo).join(tag);
        let mut out = vec![];
        for e in std::fs::read_dir(&dir).with_context(|| format!("{repo} has no release {tag}"))? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if e.path().is_file() && name != FILE {
                out.push(Asset {
                    name,
                    url: e.path().to_string_lossy().into_owned(),
                    size: e.metadata()?.len(),
                    sha256: None,
                });
            }
        }
        Ok(out)
    }
    fn manifest(&self, repo: &Repo, tag: &str) -> Result<String> {
        std::fs::read_to_string(self.repo(repo).join(tag).join(FILE))
            .with_context(|| format!("{repo}@{tag} has no {FILE} file"))
    }
    fn download(&self, asset: &Asset, to: &Path) -> Result<()> {
        std::fs::copy(&asset.url, to).with_context(|| format!("cannot copy {}", asset.url))?;
        Ok(())
    }
    fn search(&self, _: &str) -> Result<Vec<Found>> {
        bail!("a folder of packages cannot be searched")
    }
}

//! Packages on GitHub: releases for the versions, the repository for the `.wpm` file.
use crate::manifest::{Repo, FILE};
use crate::source::{Asset, Found, Source};
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Repositories carry this topic to be found by `wpm search`.
pub const TOPIC: &str = "wpm-package";

pub struct GitHub {
    agent: ureq::Agent,
    /// Raises the number of questions GitHub answers per hour, and opens private repositories.
    token: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}
#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    /// `sha256:<hex>`; older releases have none.
    #[serde(default)]
    digest: Option<String>,
}
#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    items: Vec<SearchItem>,
}
#[derive(Deserialize)]
struct SearchItem {
    full_name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    stargazers_count: u64,
}

impl GitHub {
    pub fn new(token: Option<String>) -> Result<GitHub> {
        // The certificates of the system, so that it works behind a company's proxy too.
        let tls = native_tls::TlsConnector::new().context("cannot set up a secure connection")?;
        let agent = ureq::AgentBuilder::new()
            .tls_connector(Arc::new(tls))
            .try_proxy_from_env(true)
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(60))
            .user_agent(concat!("wpm/", env!("CARGO_PKG_VERSION")))
            .build();
        Ok(GitHub { agent, token })
    }

    fn get(&self, url: &str, what: &str) -> Result<ureq::Response> {
        let mut r = self
            .agent
            .get(url)
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28");
        // The token is for GitHub's own answers only; files are fetched from wherever GitHub keeps them.
        if let Some(t) = self
            .token
            .as_ref()
            .filter(|_| url.starts_with("https://api.github.com/"))
        {
            r = r.set("Authorization", &format!("Bearer {t}"));
        }
        match r.call() {
            Ok(r) => Ok(r),
            Err(ureq::Error::Status(404, _)) => Err(anyhow!("{what}")),
            Err(ureq::Error::Status(code @ (403 | 429), r))
                if r.header("x-ratelimit-remaining") == Some("0") =>
            {
                bail!("GitHub answers no more questions for now ({code}). Set GITHUB_TOKEN to be asked less often to wait.")
            }
            Err(ureq::Error::Status(code, _)) => bail!("GitHub answered {code} for {url}"),
            Err(e) => Err(anyhow!(e)).with_context(|| format!("cannot reach {url}")),
        }
    }

    fn release(&self, repo: &Repo, tag: Option<&str>) -> Result<Release> {
        let (url, what) = match tag {
            Some(t) => (
                format!(
                    "https://api.github.com/repos/{}/{}/releases/tags/{t}",
                    repo.owner, repo.name
                ),
                format!("{}/{} has no release {t}", repo.owner, repo.name),
            ),
            None => (
                format!(
                    "https://api.github.com/repos/{}/{}/releases/latest",
                    repo.owner, repo.name
                ),
                format!(
                    "{}/{} does not exist or has no releases",
                    repo.owner, repo.name
                ),
            ),
        };
        self.get(&url, &what)?
            .into_json()
            .context("GitHub's answer about the release cannot be read")
    }
}

impl Source for GitHub {
    fn latest(&self, repo: &Repo) -> Result<String> {
        Ok(self.release(repo, None)?.tag_name)
    }
    fn assets(&self, repo: &Repo, tag: &str) -> Result<Vec<Asset>> {
        let r = self.release(repo, Some(tag))?;
        Ok(r.assets
            .into_iter()
            .map(|a| Asset {
                name: a.name,
                url: a.browser_download_url,
                size: a.size,
                sha256: a
                    .digest
                    .and_then(|d| d.strip_prefix("sha256:").map(str::to_lowercase)),
            })
            .collect())
    }
    fn manifest(&self, repo: &Repo, tag: &str) -> Result<String> {
        let url = format!(
            "https://raw.githubusercontent.com/{}/{}/{tag}/{FILE}",
            repo.owner, repo.name
        );
        let what = format!(
            "{}/{} is not a wpm package: it has no {FILE} file at {tag}",
            repo.owner, repo.name
        );
        self.get(&url, &what)?
            .into_string()
            .context("the .wpm file cannot be read")
    }
    fn download(&self, asset: &Asset, to: &Path) -> Result<()> {
        let r = self.get(
            &asset.url,
            &format!("{} is gone from the release", asset.name),
        )?;
        let mut file =
            std::fs::File::create(to).with_context(|| format!("cannot write {}", to.display()))?;
        std::io::copy(&mut r.into_reader(), &mut file)
            .with_context(|| format!("the download of {} broke off", asset.name))?;
        Ok(())
    }
    fn search(&self, words: &str) -> Result<Vec<Found>> {
        let q: String = format!("{words} topic:{TOPIC}")
            .trim()
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b == b'-' || b == b':' {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let url =
            format!("https://api.github.com/search/repositories?q={q}&sort=stars&per_page=30");
        let s: Search = self
            .get(&url, "GitHub's search is not there")?
            .into_json()
            .context("GitHub's answer to the search cannot be read")?;
        Ok(s.items
            .into_iter()
            .map(|i| Found {
                repo: i.full_name,
                description: i.description.unwrap_or_default(),
                stars: i.stargazers_count,
            })
            .collect())
    }
}

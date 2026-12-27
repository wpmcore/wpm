//! Packages on GitHub: releases for the versions, the repository for the `.wpm` file.
use crate::limits::{self, LARGEST_ANSWER, LARGEST_MANIFEST, MOST_REDIRECTS};
use crate::manifest::{Repo, FILE};
use crate::paths::TOKEN_VARIABLES;
use crate::source::{save, Asset, Found, Source};
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Repositories carry this topic to be found by `wpm search`.
pub const TOPIC: &str = "wpm-package";

/// The one place the token is sent to.
const API: &str = "https://api.github.com/";

pub struct GitHub {
    /// Does not follow redirects; `follow` does.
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

/// Whether a request to this address may carry the token.
fn takes_token(url: &str) -> bool {
    url.starts_with(API)
}

/// The address a redirect leads to. `None` when it is not https: what is asked and answered over plain http
/// can be read and changed on the way.
fn next_url(from: &str, location: &str) -> Option<String> {
    let https = |s: &str| {
        s.get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    };
    if https(location) {
        Some(location.to_string())
    } else if location.starts_with("//") {
        Some(format!("https:{location}"))
    } else if location.starts_with('/') {
        let host = from.split('/').nth(2)?;
        Some(format!("https://{host}{location}"))
    } else {
        None
    }
}

/// Asks, and goes where the answers lead. At each step it is decided anew whether the address may have the
/// token, if there is one; what the library would do with it on a redirect does not matter.
fn follow(
    url: &str,
    token: Option<&str>,
    mut ask: impl FnMut(&str, Option<&str>) -> Result<ureq::Response>,
) -> Result<ureq::Response> {
    let mut at = url.to_string();
    for _ in 0..=MOST_REDIRECTS {
        let r = ask(&at, token.filter(|_| takes_token(&at)))?;
        if !matches!(r.status(), 301 | 302 | 303 | 307 | 308) {
            return Ok(r);
        }
        let to = r.header("location").unwrap_or_default();
        at = next_url(&at, to).with_context(|| {
            format!("{url} leads on to an address that is not https, and wpm does not go there")
        })?;
    }
    bail!("{url} leads on to another address more than {MOST_REDIRECTS} times")
}

fn request(agent: &ureq::Agent, url: &str, token: Option<&str>) -> ureq::Request {
    let r = agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28");
    match token {
        Some(t) => r.set("Authorization", &format!("Bearer {t}")),
        None => r,
    }
}

/// Says what went wrong in words. `what` is for a thing that is not there.
fn explain(
    answer: Result<ureq::Response, ureq::Error>,
    url: &str,
    what: &str,
) -> Result<ureq::Response> {
    match answer {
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

/// Reads an answer. `what` names it in an error.
fn json<T: serde::de::DeserializeOwned>(from: impl Read, what: &str) -> Result<T> {
    let text = limits::read(from, LARGEST_ANSWER, what)?;
    serde_json::from_slice(&text).with_context(|| format!("{what} cannot be read"))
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
            .redirects(0)
            .build();
        Ok(GitHub {
            agent,
            // A line break at the end is easily pasted along.
            token: token
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
        })
    }

    fn get(&self, url: &str, what: &str) -> Result<ureq::Response> {
        // The token is for GitHub's own answers only; files are fetched from wherever GitHub keeps them.
        let token = self.token.as_deref().filter(|_| takes_token(url));
        // The library would name it in full in its error.
        if token.is_some_and(|t| !t.bytes().all(|b| b.is_ascii_graphic())) {
            bail!(
                "the token in {} holds a character that a token cannot have. Set it again.",
                TOKEN_VARIABLES.join(" or ")
            );
        }
        follow(url, token, |at, token| self.ask(at, token, url, what))
    }

    /// One step of `follow`: redirects are answers here.
    fn ask(&self, at: &str, token: Option<&str>, url: &str, what: &str) -> Result<ureq::Response> {
        explain(request(&self.agent, at, token).call(), url, what)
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
        json(
            self.get(&url, &what)?.into_reader(),
            "GitHub's answer about the release",
        )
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
        let text = limits::read(
            self.get(&url, &what)?.into_reader(),
            LARGEST_MANIFEST,
            &format!("the {FILE} file of {}/{}@{tag}", repo.owner, repo.name),
        )?;
        Ok(String::from_utf8_lossy(&text).into_owned())
    }
    fn download(&self, asset: &Asset, to: &Path) -> Result<()> {
        let r = self.get(
            &asset.url,
            &format!("{} is gone from the release", asset.name),
        )?;
        save(r.into_reader(), asset, to)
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
        let s: Search = json(
            self.get(&url, "GitHub's search is not there")?
                .into_reader(),
            "GitHub's answer to the search",
        )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::mpsc;

    fn answer(status: u16, location: Option<&str>) -> ureq::Response {
        let to = location.map_or(String::new(), |l| format!("Location: {l}\r\n"));
        format!("HTTP/1.1 {status} Answer\r\n{to}\r\n")
            .parse()
            .unwrap()
    }

    const SECRET: Option<&str> = Some("secret");

    /// Follows these redirects from GitHub's API and then a good answer. What was asked, and whether with
    /// the token; and how it ended.
    fn walk(token: Option<&str>, redirects: &[&str]) -> (Vec<(String, bool)>, Result<u16>) {
        let mut asked = vec![];
        let end = follow("https://api.github.com/start", token, |url, token| {
            assert!(token.is_none() || token == SECRET);
            let to = redirects.get(asked.len()).copied();
            asked.push((url.to_string(), token.is_some()));
            Ok(answer(if to.is_some() { 302 } else { 200 }, to))
        });
        (asked, end.map(|r| r.status()))
    }

    #[test]
    fn only_the_api_of_github_gets_the_token() {
        assert!(takes_token("https://api.github.com/repos/a/b"));
        for url in [
            "http://api.github.com/repos/a/b",
            "https://api.github.com",
            "https://api.github.com.example.com/",
            "https://api.github.com@example.com/",
            "https://api.github.com:8443/",
            "https://example.com/https://api.github.com/",
            "https://github.com/a/b",
            "https://raw.githubusercontent.com/a/b/v1/.wpm",
        ] {
            assert!(!takes_token(url), "{url}");
        }
    }

    #[test]
    fn the_token_is_not_taken_along_to_another_host() {
        let steps = [
            "https://api.github.com/repositories/1",
            "https://example.com/x",
            "/y",
            "//api.github.com.example.com/z",
            "https://api.github.com/back",
        ];
        let (asked, end) = walk(SECRET, &steps);
        let asked: Vec<_> = asked.iter().map(|(u, t)| (u.as_str(), *t)).collect();
        assert_eq!(
            asked,
            [
                ("https://api.github.com/start", true),
                ("https://api.github.com/repositories/1", true),
                ("https://example.com/x", false),
                ("https://example.com/y", false),
                ("https://api.github.com.example.com/z", false),
                ("https://api.github.com/back", true),
            ]
        );
        assert_eq!(end.unwrap(), 200);
        // And none comes from nowhere.
        let (asked, end) = walk(None, &steps);
        assert!(asked.len() == 6 && asked.iter().all(|(_, with)| !with));
        assert_eq!(end.unwrap(), 200);
    }

    #[test]
    fn a_redirect_that_is_not_https_is_refused() {
        for to in [
            "http://api.github.com/x",
            "HTTP://example.com/x",
            "ftp://example.com/x",
            "file:///x",
            "x",
            "",
        ] {
            for token in [SECRET, None] {
                let (asked, end) = walk(token, &[to]);
                assert!(end.unwrap_err().to_string().contains("not https"), "{to}");
                assert_eq!(asked.len(), 1, "{to}");
            }
        }
    }

    #[test]
    fn redirects_come_to_an_end() {
        let to = "https://api.github.com/again";
        for token in [SECRET, None] {
            let (asked, end) = walk(token, &[to; 5]);
            assert_eq!((asked.len(), end.unwrap()), (6, 200));
            let (asked, end) = walk(token, &[to; 6]);
            assert!(end.is_err());
            assert_eq!(asked.len(), 6);
        }
    }

    #[test]
    fn a_token_that_cannot_be_sent_is_not_shown() {
        assert_eq!(
            GitHub::new(Some(" abc\r\n".into())).unwrap().token,
            Some("abc".into())
        );
        // Pasted with a line break in it. Nothing is sent: it is refused before that.
        let g = GitHub::new(Some("sec\nret".into())).unwrap();
        let e = g.latest(&Repo::parse("a/b").unwrap()).unwrap_err();
        for text in [format!("{e:#}"), format!("{e:?}")] {
            assert!(!text.contains("sec") && !text.contains("ret"), "{text}");
            assert!(text.contains("GITHUB_TOKEN"), "{text}");
        }
    }

    #[test]
    fn an_answer_of_github_has_a_limit() {
        let answer = |length: u64| {
            let text = &b"{\"items\":[]}"[..];
            let padding = std::io::repeat(b' ').take(length - text.len() as u64);
            json::<Search>(padding.chain(text), "the answer")
        };
        assert!(answer(LARGEST_ANSWER).is_ok());
        let e = answer(LARGEST_ANSWER + 1).err().expect("it was read");
        assert_eq!(e.to_string(), "the answer is larger than 8 MiB");
    }

    /// Answers every request on this computer the same way, and passes on what was asked.
    fn listen(
        answer: impl Fn(&str) -> String + Send + 'static,
    ) -> (String, mpsc::Receiver<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        let reply = answer(&url);
        std::thread::spawn(move || {
            for s in l.incoming() {
                let (mut s, mut head) = (s.unwrap(), vec![]);
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") && s.read(&mut byte).unwrap() == 1 {
                    head.push(byte[0]);
                }
                if tx.send(String::from_utf8(head).unwrap()).is_err() {
                    break;
                }
                s.write_all(reply.as_bytes()).unwrap();
            }
        });
        (url, rx)
    }
    fn redirect(to: &str) -> String {
        format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    }

    #[test]
    fn a_request_with_the_token_does_not_follow_a_redirect_by_itself() {
        let (elsewhere, asked_there) = listen(|_| redirect("/"));
        let (url, asked) = listen(move |_| redirect(&elsewhere));
        let g = GitHub::new(None).unwrap();
        let r = g.ask(&url, Some("secret"), &url, "").unwrap();
        assert_eq!(r.status(), 302);
        // It was the real thing: this one carried the token.
        let head = asked.recv().unwrap();
        assert!(head.contains("Authorization: Bearer secret"), "{head}");
        assert!(asked_there.try_recv().is_err());
    }

    #[test]
    fn a_request_without_the_token_does_not_go_on_to_plain_http() {
        let (elsewhere, asked_there) = listen(|_| "HTTP/1.1 200 OK\r\n\r\n".into());
        let (url, asked) = listen(move |_| redirect(&elsewhere));
        let g = GitHub::new(Some("secret".into())).unwrap();
        let Err(e) = g.get(&url, "") else {
            panic!("it went on")
        };
        assert!(e.to_string().contains("not https"), "{e:#}");
        assert!(asked_there.try_recv().is_err());
        // There is a token, but this is not GitHub's API.
        let head = asked.recv().unwrap().to_lowercase();
        assert!(!head.contains("authorization"), "{head}");
    }
}

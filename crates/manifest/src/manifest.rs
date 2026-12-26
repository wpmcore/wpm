//! The `.wpm` file: what a package is and how it is installed.
use crate::paths;
use anyhow::{bail, Context, Result};
use serde::Deserialize;

/// The name of the file at the root of a repository that makes it a package.
pub const FILE: &str = ".wpm";

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// What `wpm remove` and `wpm list` call it. Lowercase letters, digits, `-`, `_` and `.`.
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The oldest build of Windows it works on, like `">=26100"`.
    #[serde(default)]
    pub windows: Option<String>,
    /// Roles only one installed package can fill, like `"taskbar"`.
    #[serde(default)]
    pub provides: Vec<String>,
    /// Other packages it needs, as `owner/repo`.
    #[serde(default)]
    pub depends: Vec<String>,
    pub install: Install,
    #[serde(default)]
    pub remove: Remove,
    #[serde(default)]
    pub config: Config,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Install {
    /// The file of the release to take. `{version}` is the tag without a leading `v`, `{tag}` the tag as it is.
    pub asset: String,
    /// The folder it goes into. `%NAME%` is filled in from the environment.
    pub path: String,
    /// How many leading folders of a zip to leave out.
    #[serde(default)]
    pub strip: usize,
    /// Programs inside the package that get a command of their own.
    #[serde(default)]
    pub bin: Vec<String>,
    /// A command that sets the package up. It is waited for.
    #[serde(default)]
    pub run: Option<String>,
    /// A command that starts the package. It is left running.
    #[serde(default)]
    pub start: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    /// A command that undoes what the package did to the system, before its files go. It is waited for.
    #[serde(default)]
    pub run: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The user's own settings. They stay through updates and removal; purging deletes those in the install folder.
    #[serde(default)]
    pub files: Vec<String>,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest> {
        let m: Manifest = toml::from_str(text).context("the .wpm file cannot be read")?;
        m.check()?;
        Ok(m)
    }

    fn check(&self) -> Result<()> {
        name(&self.name)?;
        for p in &self.provides {
            name(p).with_context(|| format!("provides `{p}`"))?;
        }
        for d in &self.depends {
            let r = Repo::parse(d).with_context(|| format!("depends `{d}`"))?;
            if r.tag.is_some() {
                bail!(
                    "depends `{d}`: a package depends on another package, not on one version of it"
                );
            }
        }
        self.min_build()?;
        let a = &self.install.asset;
        if a.is_empty() || a.contains(['/', '\\']) {
            bail!("install.asset `{a}` must be the name of one file of a release");
        }
        if self.install.path.trim().is_empty() {
            bail!("install.path is empty");
        }
        for b in &self.install.bin {
            paths::inside(b).context("install.bin")?;
        }
        for c in [&self.install.run, &self.install.start, &self.remove.run]
            .into_iter()
            .flatten()
        {
            if words(c)?.is_empty() {
                bail!("a command is empty");
            }
        }
        Ok(())
    }

    /// The oldest build of Windows it runs on, if it says.
    pub fn min_build(&self) -> Result<Option<u32>> {
        let Some(w) = &self.windows else {
            return Ok(None);
        };
        let n = w.trim().strip_prefix(">=").unwrap_or(w.trim()).trim();
        match n.parse() {
            Ok(b) => Ok(Some(b)),
            Err(_) => bail!("windows `{w}` must be a build number like \">=26100\""),
        }
    }

    /// The name of the file to take from the release with this tag.
    pub fn asset(&self, tag: &str) -> String {
        self.install
            .asset
            .replace("{version}", tag.strip_prefix('v').unwrap_or(tag))
            .replace("{tag}", tag)
    }
}

fn name(n: &str) -> Result<()> {
    let ok = !n.is_empty()
        && n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
        && n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
    if !ok {
        bail!("the name `{n}` must be lowercase letters, digits, `-`, `_` or `.`, beginning with a letter or digit");
    }
    Ok(())
}

/// A command line in its words. Double quotes keep spaces together.
pub fn words(line: &str) -> Result<Vec<String>> {
    let (mut out, mut word, mut quoted, mut any) = (vec![], String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut word));
                    any = false;
                }
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if quoted {
        bail!("`{line}`: a quote is not closed");
    }
    if any {
        out.push(word);
    }
    Ok(out)
}

/// A repository on GitHub, and perhaps one version of it: `owner/repo` or `owner/repo@tag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub owner: String,
    pub name: String,
    pub tag: Option<String>,
}

impl Repo {
    pub fn parse(text: &str) -> Result<Repo> {
        let t = text.trim();
        let t = t
            .strip_prefix("https://github.com/")
            .or_else(|| t.strip_prefix("github.com/"))
            .unwrap_or(t);
        let (path, tag) = match t.split_once('@') {
            Some((p, tag)) if !tag.is_empty() => (p, Some(tag.to_string())),
            Some(_) => bail!("`{text}`: nothing after the @"),
            None => (t, None),
        };
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let part = |s: &str| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        match path.split_once('/') {
            Some((o, n)) if part(o) && part(n) => {
                if tag
                    .as_deref()
                    .is_some_and(|t| t.contains(['/', '\\', ' ', '?', '#']) || t.starts_with('.'))
                {
                    bail!("`{text}`: that is not the name of a release");
                }
                Ok(Repo {
                    owner: o.into(),
                    name: n.into(),
                    tag,
                })
            }
            _ => {
                bail!("`{text}` is not a repository: write it as owner/repo or owner/repo@version")
            }
        }
    }
    /// `owner/repo`, without a version. GitHub does not tell upper from lower case, so neither does this.
    pub fn id(&self) -> String {
        format!("{}/{}", self.owner, self.name).to_lowercase()
    }
}

impl std::fmt::Display for Repo {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)?;
        match &self.tag {
            Some(t) => write!(f, "@{t}"),
            None => Ok(()),
        }
    }
}

/// What `wpm init` writes: a file that says what to fill in.
pub fn starter(name: &str) -> String {
    format!(
        r#"# This file makes the repository a wpm package: wpm install owner/repo
name = "{name}"
description = ""
# The oldest build of Windows it works on.
# windows = ">=26100"
# Roles only one installed package can fill.
# provides = ["taskbar"]
# Other packages it needs.
# depends = ["owner/repo"]

[install]
# The file of the release to take. {{version}} is the tag without a leading v.
asset = "{name}-{{version}}-x64.zip"
# Where it goes.
path = "%LOCALAPPDATA%\\Programs\\{name}"
# Programs that get a command of their own.
# bin = ["{name}.exe"]
# A command that sets it up (waited for), and one that starts it (left running).
# run = "{name}.exe --setup"
# start = "{name}.exe"

[remove]
# Undo what it did to the system, before its files go.
# run = "{name}.exe --quit"

[config]
# The user's own settings: kept through updates and removal.
# files = ["%LOCALAPPDATA%\\{name}\\config.toml"]
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
name = "sample"
description = "A taskbar"
windows = ">=26100"
provides = ["taskbar"]

[install]
asset = "Sample-{version}-x64.zip"
path = "%LOCALAPPDATA%\\Programs\\Sample"
bin = ["sample.exe"]
start = "sample.exe"

[remove]
run = "sample.exe --quit"

[config]
files = ["%LOCALAPPDATA%\\Sample\\config.toml"]
"#;

    #[test]
    fn reads_a_whole_file() {
        let m = Manifest::parse(SAMPLE).unwrap();
        assert_eq!(m.name, "sample");
        assert_eq!(m.min_build().unwrap(), Some(26100));
        assert_eq!(m.asset("v0.5.0"), "Sample-0.5.0-x64.zip");
        assert_eq!(m.asset("0.5.0"), "Sample-0.5.0-x64.zip");
        assert_eq!(m.remove.run.as_deref(), Some("sample.exe --quit"));
        assert_eq!(m.install.strip, 0);
    }

    #[test]
    fn the_least_a_package_needs() {
        let m = Manifest::parse(
            "name = \"x\"\n[install]\nasset = \"x.exe\"\npath = \"%LOCALAPPDATA%\\\\x\"",
        )
        .unwrap();
        assert!(m.provides.is_empty() && m.remove.run.is_none() && m.config.files.is_empty());
        assert_eq!(m.min_build().unwrap(), None);
    }

    #[test]
    fn mistakes_are_named() {
        let bad =
            |change: &str, with: &str| Manifest::parse(&SAMPLE.replace(change, with)).unwrap_err();
        bad("name = \"sample\"", "name = \"Sample App\"");
        bad("windows = \">=26100\"", "windows = \"eleven\"");
        bad(
            "asset = \"Sample-{version}-x64.zip\"",
            "asset = \"../x.zip\"",
        );
        bad("bin = [\"sample.exe\"]", "bin = [\"..\\\\..\\\\cmd.exe\"]");
        bad("start = \"sample.exe\"", "start = \"sample.exe \\\"oops\"");
        bad("provides = [\"taskbar\"]", "provides = [\"Task Bar\"]");
        // A word nobody knows is a typo, and a typo in this file should not pass quietly.
        bad("description", "descripton");
    }

    #[test]
    fn the_starter_is_a_package() {
        let m = Manifest::parse(&starter("tool")).unwrap();
        assert_eq!(m.asset("v1.2.0"), "tool-1.2.0-x64.zip");
    }

    #[test]
    fn repositories() {
        let r = Repo::parse("ada/sample").unwrap();
        assert_eq!(
            (r.owner.as_str(), r.name.as_str(), r.tag.as_deref()),
            ("ada", "sample", None)
        );
        assert_eq!(
            Repo::parse("https://github.com/Ada/Sample.git")
                .unwrap()
                .id(),
            "ada/sample"
        );
        assert_eq!(
            Repo::parse("a/b@v1.0").unwrap().tag.as_deref(),
            Some("v1.0")
        );
        assert_eq!(Repo::parse("a/b@v1.0").unwrap().to_string(), "a/b@v1.0");
        for bad in [
            "sample",
            "a/b/c",
            "a/",
            "/b",
            "a/b@",
            "a b/c",
            "../x",
            "a/b@../../x",
        ] {
            assert!(Repo::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn command_lines() {
        assert_eq!(
            words("sample.exe --quit").unwrap(),
            ["sample.exe", "--quit"]
        );
        assert_eq!(
            words(r#""my tool.exe"  --name "two words" """#).unwrap(),
            ["my tool.exe", "--name", "two words", ""]
        );
        assert!(words("   ").unwrap().is_empty());
        assert!(words("\"open").is_err());
    }
}

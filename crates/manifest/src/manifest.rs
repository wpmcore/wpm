//! The `.wpm` file: what a package is and how it is installed.
use crate::{paths, text};
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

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
    /// Not used: wpm picks the folder. wpm 0.1.1 cannot read a file without it, so it stays a word that is known.
    #[serde(default)]
    pub path: Option<String>,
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
        let m: Manifest = toml::from_str(text)
            .map_err(|e| toml_error(text, &e))
            .context("the .wpm file cannot be read")?;
        m.check()?;
        Ok(m)
    }

    fn check(&self) -> Result<()> {
        self.check_characters()?;
        package_name(&self.name)?;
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
        let mut commands: BTreeMap<String, &String> = BTreeMap::new();
        for b in &self.install.bin {
            paths::inside(b).context("install.bin")?;
            let command = paths::command(b).context("install.bin")?;
            if let Some(other) = commands.get(&command) {
                bail!("install.bin: `{other}` and `{b}` would both get the command {command}");
            }
            commands.insert(command, b);
        }
        for f in &self.config.files {
            self.no_program(f, f)?;
        }
        for (key, c) in [
            ("install.run", &self.install.run),
            ("install.start", &self.install.start),
            ("remove.run", &self.remove.run),
        ] {
            let Some(c) = c else { continue };
            if words(c)?.is_empty() {
                bail!("a command is empty");
            }
            // Filled in only when it runs, which is after the package is installed. That is late to say no.
            paths::no_token(c).context(key)?;
        }
        Ok(())
    }

    /// Refuses an entry of `config.files` that leads to a program of the package. Settings are not replaced by an
    /// update, so the program would stay the old one. `leads_to` is the path of the entry from the package's folder.
    pub fn no_program(&self, entry: &str, leads_to: &str) -> Result<()> {
        let mut programs = self.install.bin.iter();
        if let Some(b) = programs.find(|b| paths::same_file(b, leads_to)) {
            bail!("config.files: `{entry}` is the program `{b}` of install.bin, and an update would not replace it");
        }
        Ok(())
    }

    /// No text in the file holds a character that could change how the plan looks on the screen.
    fn check_characters(&self) -> Result<()> {
        // Taken apart in full, so that a new key does not compile until it is in the list below.
        let Manifest {
            name,
            description,
            windows,
            provides,
            depends,
            install,
            remove,
            config,
        } = self;
        let Install {
            asset,
            path,
            strip: _,
            bin,
            run,
            start,
        } = install;
        let Remove { run: goodbye } = remove;
        let Config { files } = config;
        let one = std::slice::from_ref::<String>;
        for (key, values) in [
            ("name", one(name)),
            ("description", one(description)),
            ("windows", windows.as_slice()),
            ("provides", provides),
            ("depends", depends),
            ("install.asset", one(asset)),
            ("install.path", path.as_slice()),
            ("install.bin", bin),
            ("install.run", run.as_slice()),
            ("install.start", start.as_slice()),
            ("remove.run", goodbye.as_slice()),
            ("config.files", files),
        ] {
            let mut characters = values.iter().flat_map(|v| v.chars());
            if let Some(c) = characters.find(|c| text::is_control(*c)) {
                bail!(
                    "{key} holds a control character (U+{:04X}), and only plain text is allowed",
                    u32::from(c)
                );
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

/// What is wrong with a TOML file, in one line. The error's own text spreads over several and quotes the
/// file, which may be made to look like something else.
pub fn toml_error(text: &str, e: &toml::de::Error) -> anyhow::Error {
    // The library puts what it expected on a line of its own.
    let what = e.message().trim_end().replace("\nexpected ", ", expected ");
    match e.span() {
        Some(at) => {
            let before = text.bytes().take(at.start);
            anyhow!(
                "line {}: {what}",
                before.filter(|b| *b == b'\n').count() + 1
            )
        }
        None => anyhow!("{what}"),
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

/// Whether this can be the name of a package, which is the name of its folder too.
pub fn package_name(n: &str) -> Result<()> {
    name(n)?;
    // Windows drops a dot at the end, which would make `tool.` the folder of `tool`.
    if n.ends_with('.') || paths::is_device(n) {
        bail!("the name `{n}` cannot be used: the package gets a folder of that name, and to Windows it is a device such as `nul`, or ends in a dot");
    }
    Ok(())
}

/// What `is_tag` accepts, for an error.
pub const TAG_RULE: &str =
    "A tag is 1 to 64 letters (a to z), digits, `.`, `-`, `_` or `+`, and does not begin with `.` or `-`.";

/// Whether wpm can use this as the tag of a release. Tags become parts of addresses, file names and folders, so
/// every tag has to pass here before it is used, wherever it comes from.
pub fn is_tag(tag: &str) -> bool {
    (1..=64).contains(&tag.len())
        && !tag.starts_with(['.', '-'])
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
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
                if tag.as_deref().is_some_and(|t| !is_tag(t)) {
                    bail!("`{text}`: the tag cannot be used by wpm. {TAG_RULE}");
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
# Programs that get a command of their own.
# bin = ["{name}.exe"]
# A command that sets it up (waited for), and one that starts it (left running).
# run = "{name}.exe --setup"
# start = "{name}.exe"

[remove]
# Undo what it did to the system, before its files go.
# run = "{name}.exe --quit"

[config]
# The user's own settings: kept through updates and removal. A path from the package's folder, or a full one.
# files = ["config.toml", "%LOCALAPPDATA%\\{name}\\config.toml"]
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
        let m = Manifest::parse("name = \"x\"\n[install]\nasset = \"x.exe\"").unwrap();
        assert!(m.provides.is_empty() && m.remove.run.is_none() && m.config.files.is_empty());
        assert_eq!(m.min_build().unwrap(), None);
    }

    #[test]
    fn a_package_need_not_say_where_it_goes() {
        let parse = |path: &str| {
            Manifest::parse(&format!(
                "name = \"x\"\n[install]\nasset = \"x.exe\"\n{path}"
            ))
        };
        parse("").unwrap();
        // Files written for wpm 0.1.1 have it, and whatever it says is not looked at.
        for path in ["%LOCALAPPDATA%/x", "", "..", "%GH_TOKEN%"] {
            parse(&format!("path = '{path}'\n")).unwrap();
        }
        assert!(!starter("tool").contains("path ="));
    }

    #[test]
    fn a_name_that_cannot_be_a_folder_on_windows_is_refused() {
        let named = |name: &str| SAMPLE.replace("name = \"sample\"", &format!("name = \"{name}\""));
        for bad in [
            "nul", "con", "aux.tool", "com1", "lpt9.x", "tool.", "tool..", "a.",
        ] {
            let e = format!("{:#}", Manifest::parse(&named(bad)).expect_err(bad));
            assert!(e.contains(&format!("`{bad}`")), "{e}");
        }
        for good in ["null", "com10", "console", "a.nul", "a.b", "a..b", "7z"] {
            Manifest::parse(&named(good)).unwrap();
        }
        // A role is no folder.
        for role in ["nul", "tool."] {
            let with = format!("provides = [\"{role}\"]");
            Manifest::parse(&SAMPLE.replace("provides = [\"taskbar\"]", &with)).unwrap();
        }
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
    fn a_program_of_the_package_is_no_settings_file() {
        let parse = |bin: &str, file: &str| {
            let text = format!(
                "name = \"x\"\n[install]\nasset = \"x.zip\"\nbin = ['a.exe', '{bin}']\n[config]\nfiles = ['a.toml', '{file}']\n"
            );
            Manifest::parse(&text)
        };
        for (bin, file) in [
            ("tool.exe", "tool.exe"),
            ("tool.exe", "Tool.EXE"),
            ("bin/tool.exe", r"BIN\tool.exe"),
            (r"bin\tool.exe", "bin//./tool.exe"),
            ("./tool.exe", "tool.exe"),
            // To Windows these are one name.
            ("bin./tool.exe", "bin/tool.exe"),
        ] {
            let Err(e) = parse(bin, file) else {
                panic!("{file} was accepted beside {bin}")
            };
            let e = format!("{e:#}");
            assert!(
                e.contains("config.files") && e.contains("install.bin"),
                "{e}"
            );
            assert!(e.contains(file) && e.contains(bin), "{e}");
        }
        for file in ["tool.toml", "tool.exe.toml", "bin/tool.exe", "tool"] {
            parse("tool.exe", file).unwrap();
        }
    }

    #[test]
    fn a_control_character_is_refused_and_its_key_named() {
        let refused = |change: &str, with: &str, key: &str| {
            assert!(SAMPLE.contains(change), "{change}");
            let Err(e) = Manifest::parse(&SAMPLE.replace(change, with)) else {
                panic!("{key} was accepted")
            };
            let e = format!("{e:#}");
            assert!(e.contains(key) && e.contains("control character"), "{e}");
            assert!(!e.chars().any(crate::text::is_control), "{e:?}");
        };
        // The two that matter most: a line of the plan taken away, and one added.
        let esc = r#"description = "A taskbar\u001b[2K""#;
        refused(r#"description = "A taskbar""#, esc, "description");
        let newline = r#"run = "sample.exe\n  starts     nothing"
start = "sample.exe""#;
        refused(r#"start = "sample.exe""#, newline, "install.run");
        // The mark for Arabic letters turns the direction too.
        let mark = r#"description = "A taskbar\u061c""#;
        refused(r#"description = "A taskbar""#, mark, "description");
        // And every other key that holds text.
        for (key, change) in [
            ("name", "\"sample\""),
            ("windows", "\">=26100\""),
            ("provides", "\"taskbar\""),
            ("install.asset", "\"Sample-{version}-x64.zip\""),
            ("install.path", "\"%LOCALAPPDATA%\\\\Programs\\\\Sample\""),
            ("install.bin", "[\"sample.exe\"]"),
            ("install.start", "start = \"sample.exe\""),
            ("remove.run", "\"sample.exe --quit\""),
            (
                "config.files",
                "\"%LOCALAPPDATA%\\\\Sample\\\\config.toml\"",
            ),
        ] {
            let with = match change.rfind('"') {
                Some(end) => format!("{}\\u202e{}", &change[..end], &change[end..]),
                None => panic!("{change}"),
            };
            refused(change, &with, key);
        }
        let depends = "provides = [\"taskbar\"]\ndepends = [\"a/b\\u0007\"]";
        refused("provides = [\"taskbar\"]", depends, "depends");
    }

    #[test]
    fn a_command_that_names_the_token_is_refused() {
        let with = |key: &str, command: &str| {
            let (table, key) = key.split_once('.').unwrap();
            let mut text = "name = \"x\"\n[install]\nasset = \"x.exe\"\npath = \"y\"\n".to_string();
            if table != "install" {
                text += &format!("[{table}]\n");
            }
            Manifest::parse(&format!("{text}{key} = \"{command}\"\n"))
        };
        for key in ["install.run", "install.start", "remove.run"] {
            for name in ["%GITHUB_TOKEN%", "%GH_TOKEN%", "%gh_Token%"] {
                let Err(e) = with(key, &format!("x.exe %HOME% --with={name}")) else {
                    panic!("{key} with {name} was accepted")
                };
                let e = format!("{e:#}");
                assert!(e.contains(key) && e.contains(name), "{e}");
            }
            // These are only words: nothing is filled in.
            for fine in [
                "x.exe GITHUB_TOKEN",
                "x.exe %%GITHUB_TOKEN%%",
                "x.exe %HOME%GH_TOKEN%HOME%",
            ] {
                with(key, fine).unwrap();
            }
        }
    }

    #[test]
    fn an_unreadable_file_is_explained_in_one_line() {
        for (text, line) in [
            ("name = \"x\"\nnot toml", "line 2"),
            ("name = \"x\"\nbroken = \"open", "line 2"),
            ("name = 3", "line 1"),
            ("\n\ndescripton = \"x\"", "line 3"),
        ] {
            let e = format!("{:#}", Manifest::parse(text).unwrap_err());
            assert!(e.contains(line) && !e.contains('\n'), "{e}");
        }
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
    fn a_program_whose_command_would_have_a_bad_name_is_refused() {
        let parse = |bin: &str| {
            let text = format!(
                "name = \"x\"\n[install]\nasset = \"x.zip\"\npath = \"%X%/x\"\nbin = ['{bin}']\n"
            );
            Manifest::parse(&text)
        };
        for good in ["tool.exe", "bin/Tool.EXE", "a b/größe/x.exe", "tool"] {
            parse(good).unwrap();
        }
        for bad in [
            "my tool.exe",
            "größe.exe",
            "bin/NUL.exe",
            ".hidden.exe",
            "a%b.exe",
        ] {
            let e = format!("{:#}", parse(bad).expect_err(bad));
            assert!(e.contains("install.bin") && e.contains(bad), "{e}");
        }
    }

    #[test]
    fn two_programs_with_one_command_are_refused() {
        let parse = |bin: &str| {
            let text = format!(
                "name = \"x\"\n[install]\nasset = \"x.zip\"\npath = \"%X%/x\"\nbin = [{bin}]\n"
            );
            Manifest::parse(&text)
        };
        parse("'a/run.exe', 'b/walk.exe', 'run.x.exe'").unwrap();
        for (one, two) in [
            ("a/run.exe", "b/run.exe"),
            ("run.exe", "RUN.cmd"),
            ("run", "run"),
        ] {
            let list = format!("'other.exe', '{one}', 'more.exe', '{two}'");
            let e = format!("{:#}", parse(&list).expect_err(one));
            assert!(e.contains("install.bin"), "{e}");
            assert!(e.contains(&format!("`{one}` and `{two}`")), "{e}");
        }
    }

    #[test]
    fn a_tag_is_short_and_plain() {
        let long = "1".repeat(64);
        for good in [
            "v1.2.3",
            "1",
            "V1_rc-2+build.5",
            "_x",
            "+1",
            "v1..2",
            "v1.",
            &long,
        ] {
            let r = Repo::parse(&format!("a/b@{good}"));
            assert_eq!(r.unwrap().tag.as_deref(), Some(good));
        }
        let too_long = "1".repeat(65);
        for bad in [
            ".",
            "..",
            ".1",
            "-1",
            "--yes",
            "v1/2",
            "v1/../2",
            r"v1\2",
            "v1%2f2",
            "v 1",
            "v1#2",
            "v1?2",
            "v1@2",
            "v1:2",
            "v1&2",
            "v1\n2",
            "v1\0",
            "vé",
            "v１",
            "v1\u{202e}",
            &too_long,
        ] {
            let e = Repo::parse(&format!("a/b@{bad}")).expect_err(bad);
            assert!(e.to_string().contains("tag"), "{e}");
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

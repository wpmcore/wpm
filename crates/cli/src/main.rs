use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use wpm_core::github::{GitHub, TOPIC};
use wpm_core::install::{self, Ctx, Plan};
use wpm_core::manifest::{self, Manifest, Repo};
use wpm_core::paths::{self, system_env};
use wpm_core::source::{Folder, Source};
use wpm_core::state::Installed;

/// A package manager for the tools that make Windows better.
///
/// A package is a GitHub repository with a .wpm file at its root; its versions are its releases.
#[derive(Parser)]
#[command(name = "wpm", version, max_term_width = 100)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Install packages, or bring them to another version
    Install {
        /// owner/repo for the newest release, owner/repo@tag for one release
        #[arg(required = true)]
        packages: Vec<String>,
        /// Do not ask before going ahead
        #[arg(short, long)]
        yes: bool,
    },
    /// Remove packages; their settings stay
    Remove {
        #[arg(required = true)]
        names: Vec<String>,
        /// Remove the settings in the package's folder too
        #[arg(long)]
        purge: bool,
        /// Do not ask before going ahead
        #[arg(short, long)]
        yes: bool,
    },
    /// Bring installed packages to their newest release
    Update {
        /// Only these; all of them when left out
        names: Vec<String>,
        /// Do not ask before going ahead
        #[arg(short, long)]
        yes: bool,
    },
    /// Show what is installed
    List,
    /// Show what a package is and what installing it would do
    Info {
        /// owner/repo, owner/repo@tag, or the name of an installed package
        package: String,
    },
    /// Find packages on GitHub
    Search { words: Vec<String> },
    /// Write a .wpm file to start a package from
    Init {
        /// The name of the package; the name of the folder when left out
        name: Option<String>,
    },
    /// Check a .wpm file for mistakes
    Check {
        /// The file; .wpm in this folder when left out
        file: Option<PathBuf>,
    },
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

/// The build of this Windows.
fn build() -> Option<u32> {
    #[cfg(windows)]
    return Some(windows_version::OsVersion::current().build);
    #[cfg(not(windows))]
    None
}

fn source() -> Result<Box<dyn Source>> {
    Ok(match system_env("WPM_SOURCE") {
        Some(dir) => Box::new(Folder(dir.into())),
        None => Box::new(GitHub::new(
            system_env("GITHUB_TOKEN").or_else(|| system_env("GH_TOKEN")),
        )?),
    })
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::Init { name } => return init(name),
        Cmd::Check { file } => return check(file),
        _ => {}
    }
    let source = source()?;
    let home = paths::home(&system_env)?;
    let ctx = Ctx {
        source: source.as_ref(),
        home,
        env: &system_env,
        build: build(),
        run: true,
        say: &|m| println!("  {m}"),
    };
    let mut state = Installed::load(&ctx.home)?;
    match cli.cmd {
        Cmd::Install { packages, yes } => {
            let wanted = packages
                .iter()
                .map(|p| Repo::parse(p))
                .collect::<Result<Vec<_>>>()?;
            install(&ctx, &mut state, &wanted, yes)
        }
        Cmd::Update { names, yes } => {
            let names = if names.is_empty() {
                state.packages.keys().cloned().collect()
            } else {
                names
            };
            if names.is_empty() {
                println!("Nothing is installed.");
                return Ok(());
            }
            let wanted = names
                .iter()
                .map(|n| match state.packages.get(n) {
                    Some(p) => Repo::parse(&p.repo),
                    None => bail!("{n} is not installed. `wpm list` shows what is."),
                })
                .collect::<Result<Vec<_>>>()?;
            install(&ctx, &mut state, &wanted, yes)
        }
        Cmd::Remove { names, purge, yes } => {
            for n in &names {
                let Some(p) = state.packages.get(n) else {
                    bail!("{n} is not installed. `wpm list` shows what is.")
                };
                println!("{n} {}", p.tag);
                println!("  folder     {}", p.path.display());
                if let Some(c) = &p.remove_run {
                    println!("  runs       {c}");
                }
                for c in &p.config {
                    println!(
                        "  {}  {}",
                        if purge && install::purged(p, c) {
                            "deletes  "
                        } else {
                            "keeps    "
                        },
                        c.display()
                    );
                }
            }
            if !agreed(yes, "Remove?")? {
                return Ok(());
            }
            for n in &names {
                println!("Removing {n}");
                install::remove(&ctx, &mut state, n, purge)?;
            }
            println!("Done.");
            Ok(())
        }
        Cmd::List => {
            if state.packages.is_empty() {
                println!("Nothing is installed. Try: wpm search");
            }
            let wide = state.packages.keys().map(|n| n.len()).max().unwrap_or(0);
            for (n, p) in &state.packages {
                println!("{n:wide$}  {:10}  {}", p.tag, p.repo);
            }
            Ok(())
        }
        Cmd::Info { package } => {
            if let Some(p) = state.packages.get(&package) {
                println!("{package} {}  ({})", p.tag, p.repo);
                if !p.description.is_empty() {
                    println!("  {}", p.description);
                }
                println!("  folder     {}", p.path.display());
                println!("  file       {}, sha256 {}", p.asset, p.sha256);
                for (what, list) in [
                    ("commands ", &p.shims),
                    ("is a     ", &p.provides),
                    ("needs    ", &p.depends),
                ] {
                    if !list.is_empty() {
                        println!("  {what}  {}", list.join(", "));
                    }
                }
                for c in &p.config {
                    println!("  settings   {}", c.display());
                }
                return Ok(());
            }
            // As if nothing were installed, but settings a removed package left are still its own.
            let fresh = Installed {
                leftovers: state.leftovers.clone(),
                ..Installed::default()
            };
            let r = install::plan(
                &ctx,
                &fresh,
                &[Repo::parse(&package).context("not an installed package either")?],
            )?;
            r.plans.iter().for_each(show);
            Ok(())
        }
        Cmd::Search { words } => {
            let found = ctx.source.search(&words.join(" "))?;
            if found.is_empty() {
                println!(
                    "Nothing found. Packages are repositories on GitHub with the topic {TOPIC}."
                );
            }
            let wide = found.iter().map(|f| f.repo.len()).max().unwrap_or(0);
            for f in found {
                println!("{:wide$}  ★{:<5} {}", f.repo, f.stars, f.description);
            }
            Ok(())
        }
        Cmd::Init { .. } | Cmd::Check { .. } => unreachable!(),
    }
}

fn install(ctx: &Ctx, state: &mut Installed, wanted: &[Repo], yes: bool) -> Result<()> {
    let r = install::plan(ctx, state, wanted)?;
    for c in &r.current {
        println!("{c} is installed already.");
    }
    if r.plans.is_empty() {
        return Ok(());
    }
    r.plans.iter().for_each(show);
    if !agreed(yes, "Go ahead?")? {
        return Ok(());
    }
    for p in &r.plans {
        println!("{} {}", p.manifest.name, p.tag);
        install::apply(ctx, state, p)?;
    }
    println!("Done.");
    let bin = ctx.home.join("bin");
    let on_path =
        std::env::var_os("PATH").is_some_and(|v| std::env::split_paths(&v).any(|d| d == bin));
    if !on_path && r.plans.iter().any(|p| !p.shims.is_empty()) {
        println!(
            "\nTo use the new commands from any terminal, put wpm's bin folder on your PATH once:"
        );
        if cfg!(windows) {
            println!("  [Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ';{}', 'User')", bin.display());
        } else {
            println!("  export PATH=\"$PATH:{}\"", bin.display());
        }
    }
    Ok(())
}

/// What a plan would do, for the user to read before agreeing.
fn show(p: &Plan) {
    let m = &p.manifest;
    match &p.from {
        Some(from) => println!(
            "{} {from} → {}  ({}/{})",
            m.name, p.tag, p.repo.owner, p.repo.name
        ),
        None => println!("{} {}  ({}/{})", m.name, p.tag, p.repo.owner, p.repo.name),
    }
    if !m.description.is_empty() {
        println!("  {}", m.description);
    }
    let checked = if p.asset.sha256.is_some() {
        "checked against the release's sha256"
    } else {
        "the release publishes no checksum"
    };
    println!(
        "  file       {}, {}, {checked}",
        p.asset.name,
        install::size(p.asset.size)
    );
    println!("  folder     {}", p.path.display());
    let lines = [
        ("runs     ", &m.install.run),
        ("starts   ", &m.install.start),
        ("on remove", &m.remove.run),
    ];
    for (what, c) in lines {
        if let Some(c) = c {
            println!("  {what}  {c}");
        }
    }
    for (what, list) in [
        ("commands ", &p.shims),
        ("is a     ", &m.provides),
        ("needs    ", &m.depends),
    ] {
        if !list.is_empty() {
            println!("  {what}  {}", list.join(", "));
        }
    }
    for c in &p.config {
        println!("  settings   {}", c.display());
    }
}

fn agreed(yes: bool, question: &str) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        bail!("nobody is there to ask. Say --yes to go ahead without asking.");
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn init(name: Option<String>) -> Result<()> {
    let file = PathBuf::from(manifest::FILE);
    if file.exists() {
        bail!("there is a {} file here already", manifest::FILE);
    }
    let name = match name {
        Some(n) => n,
        None => {
            let dir = std::env::current_dir()?;
            let n = dir
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            n.chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                        c
                    } else {
                        '-'
                    }
                })
                .collect::<String>()
                .trim_start_matches(['-', '_', '.'])
                .to_string()
        }
    };
    let text = manifest::starter(&name);
    Manifest::parse(&text).with_context(|| format!("`{name}` cannot be the name of a package"))?;
    std::fs::write(&file, text)?;
    println!("Wrote {}. Fill it in, then: wpm check", manifest::FILE);
    println!("To be found by `wpm search`, give the repository the topic {TOPIC}.");
    Ok(())
}

fn check(file: Option<PathBuf>) -> Result<()> {
    let file = file.unwrap_or_else(|| manifest::FILE.into());
    let text = std::fs::read_to_string(&file)
        .with_context(|| format!("cannot read {}", file.display()))?;
    let m = Manifest::parse(&text)?;
    println!("{} is a package: {}", file.display(), m.name);
    println!(
        "  file       {}   (for a release tagged v1.2.3: {})",
        m.install.asset,
        m.asset("v1.2.3")
    );
    // On this computer; the variables may be set differently elsewhere.
    match paths::expand(&m.install.path, &system_env).and_then(|p| paths::install_dir(&p)) {
        Ok(p) => println!("  folder     {}", p.display()),
        Err(e) => println!("  folder     {}   (here: {e:#})", m.install.path),
    }
    for (what, c) in [
        ("runs     ", &m.install.run),
        ("starts   ", &m.install.start),
        ("on remove", &m.remove.run),
    ] {
        if let Some(c) = c {
            println!("  {what}  {c}");
        }
    }
    Ok(())
}

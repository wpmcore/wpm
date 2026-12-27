//! Installing, updating and removing.
//!
//! First a plan is made, which changes nothing: what would be fetched, where it would go and what
//! would be run. The user sees it and agrees. Then the plan is carried out, and the new version is
//! downloaded, checked and unpacked in full before the old one is touched.
use crate::limits::{amount, MOST_DEPENDENCIES, MOST_DOWNLOADED, MOST_ENTRIES, MOST_UNPACKED};
use crate::links;
use crate::manifest::{self, is_tag, Manifest, Repo, TAG_RULE};
use crate::paths::{self, Env, Settings};
use crate::source::{Asset, Source};
use crate::state::{Installed, Leftovers, Package};
use crate::unpack::unzip;
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where wpm itself comes from.
const OWN_REPO: &str = "wpmcore/wpm";

pub struct Ctx<'a> {
    pub source: &'a dyn Source,
    /// wpm's own folder.
    pub home: PathBuf,
    pub env: Env<'a>,
    /// The build of this Windows; `None` where that cannot be told, and then packages are not held to theirs.
    pub build: Option<u32>,
    /// Whether the commands of packages are run.
    pub run: bool,
    /// Tells the user what is going on. The text holds words of packages as they are: clean it before showing it.
    pub say: &'a dyn Fn(&str),
}

/// One package that is going to be installed or updated.
#[derive(Debug, Clone)]
pub struct Plan {
    pub repo: Repo,
    pub tag: String,
    pub manifest: Manifest,
    pub asset: Asset,
    pub path: PathBuf,
    /// The folder it is in now, when that is another one. wpm 0.1.1 let packages choose.
    pub moves_from: Option<PathBuf>,
    /// Where the folder it is in now leads, when that is a link. Only the link is removed.
    pub link_to: Option<String>,
    /// The user's settings, all by their full paths.
    pub config: Vec<PathBuf>,
    /// Those of them that the package named by a path in its own folder, by that path.
    pub beside: Vec<PathBuf>,
    /// The names of the commands it gets.
    pub shims: Vec<String>,
    /// The version that is installed now.
    pub from: Option<String>,
}

#[derive(Debug, Default)]
pub struct Resolved {
    /// In the order to carry them out: what is needed comes before what needs it.
    pub plans: Vec<Plan>,
    /// Asked for, but there already in that version.
    pub current: Vec<String>,
}

/// Works out what installing these would mean. Nothing on the computer changes.
pub fn plan(ctx: &Ctx, state: &Installed, wanted: &[Repo]) -> Result<Resolved> {
    let mut out = Resolved::default();
    let named: Vec<String> = wanted.iter().map(Repo::id).collect();
    for w in wanted {
        resolve(ctx, state, w, &named, &mut vec![], &mut out)?;
    }
    // Roles and commands: only one package can have each.
    // A folder that is not a package's is never emptied, and nothing has to keep out of it.
    let others: Vec<(&String, &Package, Option<PathBuf>)> = state
        .packages
        .iter()
        .filter(|(n, _)| !out.plans.iter().any(|q| &q.manifest.name == *n))
        .map(|(n, p)| {
            let own = is_packages(&ctx.home, &p.path).is_ok();
            (n, p, own.then(|| place(&p.path)))
        })
        .collect();
    // Where each goes, and the folder it moves out of.
    let folders: Vec<(PathBuf, Option<PathBuf>)> = out
        .plans
        .iter()
        .map(|p| (place(&p.path), p.moves_from.as_deref().map(place)))
        .collect();
    for (i, (p, (to, from))) in out.plans.iter().zip(&folders).enumerate() {
        for (name, other, there) in &others {
            if let Some(role) = p
                .manifest
                .provides
                .iter()
                .find(|r| other.provides.contains(r))
            {
                bail!("{} and {name} are both a {role}, and there can be one. Remove {name} first: wpm remove {name}", p.manifest.name);
            }
            if let Some(s) = p.shims.iter().find(|s| other.shims.contains(s)) {
                bail!("{} and {name} both want the command {s}", p.manifest.name);
            }
            if there.as_ref().is_some_and(|there| overlap(to, there)) {
                bail!(
                    "{} would be installed into the folder of {name} ({})",
                    p.manifest.name,
                    other.path.display()
                );
            }
        }
        for (q, (q_to, q_from)) in out.plans.iter().zip(&folders).take(i) {
            if let Some(role) = p
                .manifest
                .provides
                .iter()
                .find(|r| q.manifest.provides.contains(r))
            {
                bail!(
                    "{} and {} are both a {role}, and there can be one",
                    p.manifest.name,
                    q.manifest.name
                );
            }
            if let Some(s) = p.shims.iter().find(|s| q.shims.contains(s)) {
                bail!(
                    "{} and {} both want the command {s}",
                    p.manifest.name,
                    q.manifest.name
                );
            }
            // The folder one moves out of is emptied. The other cannot be in there by then.
            let emptied = |old: &Option<PathBuf>, new: &Path| {
                old.as_ref().is_some_and(|old| overlap(old, new))
            };
            if overlap(to, q_to) || emptied(from, q_to) || emptied(q_from, to) {
                bail!(
                    "{} and {} would share a folder ({})",
                    p.manifest.name,
                    q.manifest.name,
                    p.path.display()
                );
            }
        }
    }
    Ok(out)
}

/// Windows does not tell `Config.toml` from `config.toml`, nor one slash from the other. Neither does this.
fn plain(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().replace('\\', "/")
}
fn within(inner: &Path, outer: &Path) -> bool {
    Path::new(&plain(inner)).starts_with(plain(outer))
}
fn same(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        plain(a) == plain(b)
    } else {
        a == b
    }
}
/// Whether one of these folders is the other or is in it. A folder can have several names: see `on_disk`.
fn overlap(a: &Path, b: &Path) -> bool {
    within(a, b) || within(b, a)
}
/// Whether a file is one of those to keep.
fn kept(keep: &[PathBuf], p: &Path) -> bool {
    keep.iter().any(|k| same(k, p))
}
/// Whether a file that was written down is in this folder. The list of what is installed is a file anyone
/// can write to, so a `..` is looked for again: it can lead out of the folder.
fn belongs(file: &Path, folder: &Path) -> bool {
    within(file, folder) && paths::config_file(&file.to_string_lossy()).is_ok()
}

fn resolve(
    ctx: &Ctx,
    state: &Installed,
    want: &Repo,
    named: &[String],
    above: &mut Vec<String>,
    out: &mut Resolved,
) -> Result<()> {
    let id = want.id();
    if above.contains(&id) {
        bail!("{} needs itself: {} → {id}", above[0], above.join(" → "));
    }
    if out.plans.iter().any(|p| p.repo.id() == id) {
        return Ok(());
    }
    let installed = state.from_repo(&id);
    // What something else needs is left as it is when it is there; `wpm update` is for the rest.
    if !above.is_empty() && installed.is_some() {
        return Ok(());
    }
    let tag = match &want.tag {
        Some(t) => t.clone(),
        None => ctx.source.latest(want)?,
    };
    if !is_tag(&tag) {
        // It can be as long as an answer of GitHub.
        let mut shown: String = tag.chars().take(64).collect();
        if shown.len() < tag.len() {
            shown.push('…');
        }
        bail!("{id}: the release has the tag `{shown}`, which cannot be used by wpm. {TAG_RULE}");
    }
    // The folder it is in. One that cannot be a package's is not looked at any further.
    let now = installed
        .map(|(_, p)| &p.path)
        .filter(|now| is_packages(&ctx.home, now).is_ok());
    if let Some((name, _)) = installed.filter(|(_, p)| p.tag == tag) {
        if now.is_some_and(|now| now.exists()) {
            out.current.push(format!("{name} {tag}"));
            return Ok(());
        }
    }
    // What is above gets its plan once everything it needs has one.
    let planned = out.plans.iter().map(|p| p.repo.id());
    let needed = planned.chain(above.iter().cloned());
    if !named.contains(&id) && needed.filter(|n| !named.contains(n)).count() >= MOST_DEPENDENCIES {
        bail!("{id} is one too many: what you named may need at most {MOST_DEPENDENCIES} packages more");
    }
    let m = Manifest::parse(&ctx.source.manifest(want, &tag)?)
        .with_context(|| format!("{id}@{tag}"))?;
    let name = &m.name;
    if name == "wpm" && id != OWN_REPO {
        bail!("{id} calls itself wpm, and that name belongs to {OWN_REPO} alone");
    }
    match (installed, state.packages.get(name)) {
        (Some((old, _)), _) if old != name => bail!("{id} is installed as {old} and now calls itself {name}. Remove {old} first: wpm remove {old}"),
        (None, Some(other)) => bail!("a package called {name} is installed already, from {}", other.repo),
        _ => {}
    }
    if let (Some(have), Some(need)) = (ctx.build, m.min_build()?) {
        if have < need {
            bail!("{name} {tag} needs Windows build {need} or newer; this is build {have}");
        }
    }
    let file = m.asset(&tag);
    let assets = ctx.source.assets(want, &tag)?;
    let Some(asset) = assets.iter().find(|a| a.name == file).cloned() else {
        let there: Vec<&str> = assets.iter().map(|a| a.name.as_str()).collect();
        bail!(
            "{id}@{tag} has no file called {file}. It has: {}",
            if there.is_empty() {
                "nothing".into()
            } else {
                there.join(", ")
            }
        );
    };
    if asset.size > MOST_DOWNLOADED {
        bail!(
            "{id}@{tag}: {file} has {} bytes, and wpm downloads at most {}",
            asset.size,
            amount(MOST_DOWNLOADED)
        );
    }
    let path = package_dir(&ctx.home, name)?;
    let moves_from = now.filter(|now| !same(&place(now), &place(&path))).cloned();
    let (mut config, mut beside) = (vec![], vec![]);
    for entry in &m.config.files {
        let file = paths::expand(entry, ctx.env).and_then(|f| paths::settings(&f));
        let file = match file.with_context(|| format!("{name}: config.files"))? {
            Settings::Full(f) => f,
            Settings::Beside(f) => {
                beside.push(f.clone());
                path.join(f)
            }
        };
        // Once more: only now is it known where a variable or a full path leads.
        if let Ok(f) = paths::from_folder(&path, &file) {
            m.no_program(entry, &f.to_string_lossy())
                .with_context(|| name.clone())?;
        }
        config.push(file);
    }
    // Settings that stayed behind when it was removed are welcome; anything else in the folder is somebody else's.
    // Which those are is what wpm wrote down, not what the package says.
    let left: Vec<PathBuf> = state
        .leftovers
        .get(&id)
        .into_iter()
        .flatten()
        .filter(|l| same(&l.path, &path))
        .flat_map(|l| credible(&ctx.home, l))
        .collect();
    let own = now.is_some() && moves_from.is_none();
    if !own && links::is_link(&path)? {
        bail!(through_a_link(name, &path));
    }
    if !own && path.is_dir() && !only(&path, &left) {
        bail!("{name} wants to be installed into {}, which is there already and has things in it that wpm has not written down as left by {id}. Move them away first.", path.display());
    }
    let mut shims = vec![];
    for b in &m.install.bin {
        // With any ending: `wpm.exe.cmd` would be what starts when somebody types `wpm.exe`.
        let command = paths::command(b)?;
        if command.split('.').next() == Some("wpm") && id != OWN_REPO {
            bail!("{id} wants the command {command}, and the command wpm, with any ending, belongs to {OWN_REPO} alone");
        }
        shim_text(&path.join(b), cfg!(windows)).with_context(|| format!("{name}: install.bin"))?;
        shims.push(shim_name(b)?);
    }

    above.push(id);
    for d in &m.depends {
        resolve(ctx, state, &Repo::parse(d)?, named, above, out)?;
    }
    above.pop();
    out.plans.push(Plan {
        repo: Repo {
            tag: Some(tag.clone()),
            ..want.clone()
        },
        tag,
        manifest: m,
        asset,
        path,
        link_to: now.and_then(|now| link_to(now)),
        moves_from,
        config,
        beside,
        shims,
        from: installed.map(|(_, p)| p.tag.clone()),
    });
    Ok(())
}

fn through_a_link(name: &str, folder: &Path) -> String {
    format!(
        "{name} wants to be installed into {}, which is a link to {}, and wpm installs nothing through a link. Remove the link first.",
        folder.display(),
        links::leads_to(folder)
    )
}

/// The folder of a package. wpm picks it, and nothing in the package has a say in it.
pub fn package_dir(home: &Path, name: &str) -> Result<PathBuf> {
    // `WPM_HOME` can be a path from where wpm runs, and what is written down has to hold everywhere.
    let path = std::path::absolute(home)
        .with_context(|| format!("cannot tell where {} is", home.display()))?
        .join("apps")
        .join(name);
    // The check of removal: what does not pass it could be installed and never removed.
    paths::install_dir(&path.to_string_lossy())
        .context("wpm cannot keep packages there. Set WPM_HOME to another folder")?;
    Ok(path)
}

/// Whether a folder that was written down can be a package's: what can be emptied, and hold what a package left.
/// The list of what is installed is a file anyone can write to, and its folders lead to where wpm deletes.
pub fn is_packages(home: &Path, folder: &Path) -> Result<()> {
    paths::install_dir(&folder.to_string_lossy())?;
    let home = std::path::absolute(home)?;
    let apps = home.join("apps");
    // As it is written, and once more as the disk has it: a folder can have several names.
    can_be_packages(&home, &apps, folder)?;
    let (home, apps) = (on_disk(&home), on_disk(&apps));
    // Of a link only the link is removed, so what counts first is where that is. In wpm's folder it is then fine
    // wherever it leads. Elsewhere, one that leads to wpm's folder is the user's own way to it.
    if links::is_link(folder)? && can_be_packages(&home, &apps, &place(folder))? {
        return Ok(());
    }
    can_be_packages(&home, &apps, &on_disk(folder))?;
    Ok(())
}

/// Whether a folder is where wpm puts packages, `true`, or outside of wpm's own folder altogether, `false`.
fn can_be_packages(home: &Path, apps: &Path, folder: &Path) -> Result<bool> {
    if within(home, folder) || within(apps, folder) {
        bail!("it is wpm's own folder, or holds it");
    }
    // In it, wpm gives packages `apps\<name>` and nothing else. A longer path is no name.
    if let Ok(name) = Path::new(&plain(folder)).strip_prefix(plain(apps)) {
        manifest::package_name(&name.to_string_lossy())
            .context("it is in wpm's own folder, and not where a package goes")?;
        return Ok(true);
    }
    if within(folder, home) {
        bail!("it is in wpm's own folder, and not where a package goes");
    }
    Ok(false)
}

/// Where a folder is, as the disk has it. For a link that is where the link is, and not where it leads.
fn place(folder: &Path) -> PathBuf {
    match (folder.parent(), folder.file_name()) {
        (Some(above), Some(name)) if links::is_link(folder).unwrap_or(false) => {
            on_disk(above).join(name)
        }
        _ => on_disk(folder),
    }
}

/// Where the folder of a package leads, if that is a link.
pub fn link_to(folder: &Path) -> Option<String> {
    let link = links::is_link(folder).unwrap_or(false);
    link.then(|| links::leads_to(folder))
}

/// A path without links and short names such as `PROGRA~1`, as far as it exists.
fn on_disk(path: &Path) -> PathBuf {
    // Only looking at a path on a network connects to it. Nobody gets to have that done by writing one down.
    if paths::is_remote(&path.to_string_lossy()) {
        return path.to_path_buf();
    }
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for there in full.ancestors() {
        if let (Ok(real), Ok(rest)) = (there.canonicalize(), full.strip_prefix(there)) {
            return real.join(rest);
        }
    }
    full
}

/// Downloads the new version, checks it and unpacks it into `stage`. The sha256 of what was downloaded.
fn make_ready(
    ctx: &Ctx,
    plan: &Plan,
    file: &Path,
    stage: &Path,
    most_unpacked: u64,
) -> Result<String> {
    let (m, name) = (&plan.manifest, &plan.manifest.name);
    (ctx.say)(&format!(
        "Downloading {} ({})",
        plan.asset.name,
        size(plan.asset.size)
    ));
    links::unlink(file).with_context(|| format!("cannot clear {}", file.display()))?;
    ctx.source.download(&plan.asset, file)?;
    let sum = sha256(file)?;
    if let Some(want) = plan.asset.sha256.as_ref().filter(|w| **w != sum) {
        bail!("{} is not the file that was released: its sha256 is {sum}, and it should be {want}. Nothing was installed.", plan.asset.name);
    }

    links::clear(stage).with_context(|| format!("cannot clear {}", stage.display()))?;
    std::fs::create_dir_all(stage).with_context(|| format!("cannot create {}", stage.display()))?;
    if plan.asset.name.to_lowercase().ends_with(".zip") {
        unzip(file, stage, m.install.strip, most_unpacked, MOST_ENTRIES)
            .with_context(|| format!("cannot unpack {}", plan.asset.name))?;
    } else {
        std::fs::copy(file, stage.join(&plan.asset.name))?;
    }
    for b in &m.install.bin {
        if !stage.join(paths::inside(b)?).is_file() {
            bail!("{name} says it has a program {b}, and {} does not hold one. Nothing was installed.", plan.asset.name);
        }
    }
    Ok(sum)
}

/// Whether the new version leaves room for the settings that stay. Putting it into place would fail halfway if not.
fn leaves_room(plan: &Plan, old: Option<&Package>, stage: &Path) -> Result<()> {
    let there = old.into_iter().flat_map(|p| &p.config);
    // Only those in the folder are looked at.
    let there = there.filter_map(|f| paths::from_folder(&plan.path, f).ok());
    let there = there.filter(|f| links::on_the_way(&plan.path, f).is_none());
    let there = there.filter(|f| plan.path.join(f).is_file());
    for f in plan.beside.iter().cloned().chain(there) {
        let above = f.ancestors().skip(1).filter(|a| *a != Path::new(""));
        if stage.join(&f).is_dir() || above.into_iter().any(|a| stage.join(a).is_file()) {
            bail!(
                "{} is a settings file of {}, and {} has something else in its place. Nothing was installed.",
                f.display(),
                plan.manifest.name,
                plan.asset.name
            );
        }
    }
    Ok(())
}

/// Copies the settings in the folder a program leaves over those of its new version. The old ones stay.
fn bring_along(ctx: &Ctx, plan: &Plan, from: Option<&Path>, stage: &Path) -> Result<()> {
    let Some(from) = from else {
        return Ok(());
    };
    for f in &plan.beside {
        let (old, new) = (from.join(f), stage.join(f));
        // A link leads to a file that is not the package's.
        if links::on_the_way(from, f).is_some() {
            (ctx.say)(&format!(
                "Warning: {} is behind a link, and is not copied to the new folder.",
                links::shown(&old)
            ));
            continue;
        }
        if !old.is_file() {
            continue;
        }
        if let Some(dir) = new.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // One that is there can be read-only, and could not be written over.
        let _ = links::remove_one(&new);
        std::fs::copy(&old, &new)
            .with_context(|| format!("cannot copy the settings in {}", links::shown(&old)))?;
    }
    Ok(())
}

/// Carries one plan out and writes down what is installed now.
pub fn apply(ctx: &Ctx, state: &mut Installed, plan: &Plan) -> Result<()> {
    apply_within(ctx, state, plan, MOST_UNPACKED)
}

/// `apply` with a limit of its own on what is unpacked, so that a test can reach it.
fn apply_within(ctx: &Ctx, state: &mut Installed, plan: &Plan, most_unpacked: u64) -> Result<()> {
    let m = &plan.manifest;
    let name = &m.name;
    let (cache, stage) = (ctx.home.join("cache"), ctx.home.join("stage").join(name));
    for own in [&cache, &ctx.home.join("stage")] {
        // What is in there is deleted, and through a link that would be somebody else's.
        if let Some(to) = link_to(own) {
            links::remove_one(own).with_context(|| format!("cannot remove {}", own.display()))?;
            (ctx.say)(&unlinked(own, &to));
        }
        std::fs::create_dir_all(own).with_context(|| format!("cannot create {}", own.display()))?;
    }
    let file = cache.join(format!("{name}-{}", plan.asset.name));

    // All of the new version stands ready before the old one is touched.
    let old = state.packages.get(name).cloned();
    // The folder it leaves behind. Where that is now, as it may be a link that is gone when this is needed again.
    let leaves = old
        .as_ref()
        .filter(|old| plan.moves_from.is_some() || link_to(&old.path).is_some())
        .filter(|old| is_packages(&ctx.home, &old.path).is_ok())
        .map(|old| on_disk(&old.path));
    let ready = make_ready(ctx, plan, &file, &stage, most_unpacked).and_then(|sum| {
        // One that was not there when the plan was made. The link of the version that is installed is replaced.
        if (old.is_none() || plan.moves_from.is_some()) && links::is_link(&plan.path)? {
            bail!(through_a_link(name, &plan.path));
        }
        leaves_room(plan, old.as_ref(), &stage)?;
        bring_along(ctx, plan, leaves.as_deref(), &stage)?;
        Ok(sum)
    });
    if ready.is_err() {
        let _ = links::clear(&stage);
        let _ = links::remove_one(&file);
    }
    let sum = ready?;

    if let Some(old) = old {
        (ctx.say)(&format!("Replacing {name} {}", old.tag));
        // The new version can be the first to say that a file is the user's.
        let mut keep = old.config.clone();
        keep.extend(plan.beside.iter().map(|f| old.path.join(f)));
        retire(ctx, name, &old, &keep)?;
        // Once more, as a program can save its settings when it quits. The first copies are there if this fails.
        if let Err(e) = bring_along(ctx, plan, leaves.as_deref(), &stage) {
            (ctx.say)(&format!("Warning: {e:#}"));
        }
        // It moves to another folder. What stays in this one is still its own, should it come back.
        // Looked up now, as the new folder can be inside the old one.
        if plan.moves_from.is_some() {
            write_down_left(&ctx.home, state, &old);
        }
    }
    (ctx.say)(&format!(
        "Installing {name} {} into {}",
        plan.tag,
        plan.path.display()
    ));
    std::fs::create_dir_all(&plan.path)
        .with_context(|| format!("cannot create {}", plan.path.display()))?;
    merge(&stage, &plan.path, &plan.config)?;
    let _ = links::clear(&stage);
    let _ = links::remove_one(&file);

    let bin = ctx.home.join("bin");
    for (b, shim) in m.install.bin.iter().zip(&plan.shims) {
        std::fs::create_dir_all(&bin)?;
        write_shim(&bin.join(shim), &plan.path.join(b))?;
    }
    // Written down before any command of the package runs: whatever that does, it can be removed.
    state.packages.insert(
        name.clone(),
        Package {
            repo: plan.repo.id(),
            tag: plan.tag.clone(),
            asset: plan.asset.name.clone(),
            sha256: sum,
            path: plan.path.clone(),
            description: m.description.clone(),
            shims: plan.shims.clone(),
            config: plan.config.clone(),
            remove_run: m.remove.run.clone(),
            provides: m.provides.clone(),
            depends: m
                .depends
                .iter()
                .map(|d| Repo::parse(d).map(|r| r.id()))
                .collect::<Result<_>>()?,
        },
    );
    // What it left behind in this folder before is part of it again.
    forget_left(state, &plan.repo.id(), &plan.path);
    forget_gone(&ctx.home, state);
    state.save(&ctx.home)?;

    if let Some(c) = &m.install.run {
        (ctx.say)(&format!("Running {c}"));
        let ok = command(ctx, c, &plan.path, true).with_context(|| {
            format!("{name} is installed, but its setup command could not be run: {c}")
        })?;
        if !ok {
            bail!("{name} is installed, but its setup command failed: {c}");
        }
    }
    if let Some(c) = &m.install.start {
        (ctx.say)(&format!("Starting {c}"));
        command(ctx, c, &plan.path, false)
            .with_context(|| format!("{name} is installed, but could not be started: {c}"))?;
    }
    Ok(())
}

/// Whether purging a package deletes this settings file of it: only when it is in the package's own folder.
pub fn purged(home: &Path, p: &Package, file: &Path) -> bool {
    is_packages(home, &p.path).is_ok()
        && belongs(file, &p.path)
        && link_to(&p.path).is_none()
        && behind_link(p, file).is_none()
}

/// The link in a package's folder that a settings file is behind. A file that is a link itself is not behind one.
pub fn behind_link(p: &Package, file: &Path) -> Option<PathBuf> {
    let inside = paths::from_folder(&p.path, file).ok()?;
    links::on_the_way(&p.path, inside.parent()?)
}

/// What to say of a link that was removed.
fn unlinked(link: &Path, to: &str) -> String {
    format!(
        "{} was a link to {to}. The link is removed, and nothing there was touched.",
        link.display()
    )
}

/// Takes a package off the computer. The user's settings stay unless `purge` says otherwise,
/// and those outside the package's folder stay even then.
pub fn remove(ctx: &Ctx, state: &mut Installed, name: &str, purge: bool) -> Result<()> {
    let Some(p) = state.packages.get(name).cloned() else {
        bail!("{name} is not installed. `wpm list` shows what is.")
    };
    let needed = state.needed_by(name);
    if !needed.is_empty() {
        bail!(
            "{name} is needed by {}. Remove {} first.",
            needed.join(", "),
            if needed.len() == 1 { "it" } else { "them" }
        );
    }
    retire(ctx, name, &p, if purge { &[] } else { &p.config })?;
    // With a folder that cannot be right, the files said to be in it are not worth a word either.
    if purge && is_packages(&ctx.home, &p.path).is_ok() {
        // Those in the folder went with it. No other path is deleted: the package chose it, not the user.
        for c in p.config.iter().filter(|c| !purged(&ctx.home, &p, c)) {
            (ctx.say)(&format!(
                "Not deleted, because it is outside the folder of {name}: {}. Delete it yourself if you do not need it.",
                c.display()
            ));
        }
    }
    state.packages.remove(name);
    if purge {
        forget_left(state, &p.repo, &p.path);
    } else {
        write_down_left(&ctx.home, state, &p);
    }
    forget_gone(&ctx.home, state);
    state.save(&ctx.home)
}

/// Writes down which files are still in the folder of a package that has gone from it.
fn write_down_left(home: &Path, state: &mut Installed, p: &Package) {
    forget_left(state, &p.repo, &p.path);
    // `forget_gone` would drop it again. Until then, all of a folder that is not the package's would be gone through.
    if is_packages(home, &p.path).is_err() {
        return;
    }
    let mut files = vec![];
    // A folder that cannot be read is not written down, and then it is not taken for the package's own later.
    if p.path.is_dir() && list(&p.path, &mut files).is_ok() {
        let path = p.path.clone();
        let folders = state.leftovers.entry(p.repo.clone()).or_default();
        folders.push(Leftovers { path, files });
    }
}

fn forget_left(state: &mut Installed, repo: &str, folder: &Path) {
    if let Some(folders) = state.leftovers.get_mut(repo) {
        folders.retain(|l| !same(&l.path, folder));
    }
}

/// The files of a record that can be right: in the folder it names, and that a folder a package can have.
fn credible(home: &Path, l: &Leftovers) -> Vec<PathBuf> {
    if is_packages(home, &l.path).is_err() {
        return vec![];
    }
    let files = l.files.iter().filter(|f| belongs(f, &l.path));
    files.cloned().collect()
}

/// Drops from the record what the user has removed since. A file that turns up there later is not wpm's.
fn forget_gone(home: &Path, state: &mut Installed) {
    state.leftovers.retain(|_, folders| {
        folders.retain_mut(|l| {
            l.files = credible(home, l);
            l.files.retain(|f| f.symlink_metadata().is_ok());
            !l.files.is_empty()
        });
        !folders.is_empty()
    });
}

/// Lists the files and the links in a folder and the folders in it. Links are not followed.
fn list(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if links::is_link(&p)? || !p.is_dir() {
            out.push(p);
        } else {
            list(&p, out)?;
        }
    }
    Ok(())
}

/// Stops a package and takes its files away, except those in `keep`.
fn retire(ctx: &Ctx, name: &str, p: &Package, keep: &[PathBuf]) -> Result<()> {
    // Checked now, right before anything is deleted, and not only when the plan was made.
    let own = is_packages(&ctx.home, &p.path);
    if let Err(e) = &own {
        (ctx.say)(&format!(
            "Warning: {} is written down as the folder of {name}, and cannot be: {e:#}. It is not touched. If files of {name} are left somewhere, delete them yourself.",
            p.path.display()
        ));
    }
    let there = own.is_ok() && p.path.is_dir();
    if let Some(c) = p.remove_run.as_ref().filter(|_| there) {
        (ctx.say)(&format!("Running {c}"));
        // A package that cannot say goodbye is removed all the same.
        match command(ctx, c, &p.path, true) {
            Ok(true) => {}
            Ok(false) => (ctx.say)(&format!("Warning: `{c}` failed; going on")),
            Err(e) => (ctx.say)(&format!(
                "Warning: `{c}` could not be run ({e:#}); going on"
            )),
        }
    }
    let bin = ctx.home.join("bin");
    for s in &p.shims {
        // Read from the same file: a name that leads out of the folder would delete somebody else's file.
        if paths::is_shim(s) {
            let _ = links::remove_one(&bin.join(s));
        } else {
            (ctx.say)(&format!(
                "Warning: `{s}` is written down as a command file of {name}, and wpm gives no file such a name. It is not deleted. If it is in {}, delete it yourself.",
                bin.display()
            ));
        }
    }
    if own.is_err() {
        return Ok(());
    }
    let failed = || {
        format!(
            "cannot remove the files of {name} in {}. Is it still running?",
            p.path.display()
        )
    };
    // Looked at only now: the command that just ran could have put a link there.
    if links::is_link(&p.path).with_context(failed)? {
        let to = links::leads_to(&p.path);
        links::remove_one(&p.path).with_context(failed)?;
        (ctx.say)(&unlinked(&p.path, &to));
    } else if p.path.is_dir() {
        for file in &p.config {
            if let Some(link) = behind_link(p, file).filter(|link| !kept(keep, link)) {
                (ctx.say)(&format!(
                    "Warning: the settings in {} stay where they are, in {}. The link that leads there is removed.",
                    file.display(),
                    links::leads_to(&link)
                ));
            }
        }
        if wipe(&p.path, keep).with_context(failed)? {
            let _ = std::fs::remove_dir(&p.path);
        }
    }
    Ok(())
}

/// Whether a folder holds nothing but files in `keep`. A link to a folder is not looked into: what is
/// written there would land somewhere else.
fn only(dir: &Path, keep: &[PathBuf]) -> bool {
    let Ok(mut entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.all(|e| {
        let Ok(p) = e.map(|e| e.path()) else {
            return false;
        };
        match links::is_link(&p) {
            Ok(false) if p.is_dir() => only(&p, keep),
            _ => kept(keep, &p),
        }
    })
}

/// Empties a folder except for the files in `keep`. `true` when nothing is left in it. A link in it is removed,
/// or kept if it is in `keep`, and never gone through.
fn wipe(dir: &Path, keep: &[PathBuf]) -> Result<bool> {
    let mut empty = true;
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if kept(keep, &p) {
            empty = false;
        } else if !links::is_link(&p)? && p.is_dir() {
            if wipe(&p, keep)? {
                std::fs::remove_dir(&p)?;
            } else {
                empty = false;
            }
        } else {
            links::remove_one(&p).with_context(|| format!("{}", p.display()))?;
        }
    }
    Ok(empty)
}

/// Moves what is in `from` into `to`. A file in `keep` that is there already stays as it is, and so does a link.
/// Nothing is written through a link.
fn merge(from: &Path, to: &Path, keep: &[PathBuf]) -> Result<()> {
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        // No zip puts a link there, so it is another program's.
        if links::is_link(&src)? {
            continue;
        }
        if links::is_link(&dst)? {
            if kept(keep, &dst) {
                continue;
            }
            links::remove_one(&dst).with_context(|| format!("{}", dst.display()))?;
        }
        if src.is_dir() {
            std::fs::create_dir_all(&dst)?;
            merge(&src, &dst, keep)?;
        } else if !(dst.exists() && kept(keep, &dst)) {
            // Another drive cannot be moved to; it is copied to.
            if std::fs::rename(&src, &dst).is_err() {
                std::fs::copy(&src, &dst)
                    .with_context(|| format!("cannot write {}", dst.display()))?;
            }
        }
    }
    Ok(())
}

fn sha256(file: &Path) -> Result<String> {
    let mut f = std::fs::File::open(file)?;
    let (mut h, mut buf) = (Sha256::new(), vec![0u8; 1 << 16]);
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(hex::encode(h.finalize())),
            n => h.update(&buf[..n]),
        }
    }
}

/// The name of the command file a program gets.
///
/// There is no list of the commands of Windows to refuse. wpm's `bin` folder comes last on the `PATH`, so a
/// command file in it cannot hide one of them.
fn shim_name(bin: &str) -> Result<String> {
    let command = paths::command(bin)?;
    Ok(if cfg!(windows) {
        format!("{command}.cmd")
    } else {
        command
    })
}

/// What is written into a command file: it starts this program and passes on what it was given.
fn shim_text(program: &Path, windows: bool) -> Result<String> {
    let program = program.to_string_lossy();
    if program.contains(|c: char| c == '"' || c.is_control()) {
        bail!("`{program}` cannot be written into a command file: it holds a quote or a control character");
    }
    Ok(if windows {
        // Between quotes `&`, `^` and spaces are plain text to cmd. Only `%` is not, and two stand for one.
        let program = program.replace('%', "%%");
        format!("@echo off\r\n\"{program}\" %*\r\n")
    } else {
        format!("#!/bin/sh\nexec \"{program}\" \"$@\"\n")
    })
}

fn write_shim(shim: &Path, program: &Path) -> Result<()> {
    links::unlink(shim)?;
    std::fs::write(shim, shim_text(program, cfg!(windows))?)?;
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Runs a command of a package in its folder.
/// Waited for: `true` when it ended well. Not waited for: `true` when it started.
fn command(ctx: &Ctx, line: &str, dir: &Path, wait: bool) -> Result<bool> {
    if !ctx.run {
        return Ok(true);
    }
    let mut c = prepare(ctx, line, dir)?;
    if wait {
        Ok(c.status()?.success())
    } else {
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(true)
    }
}

/// A command of a package, ready to be started. A program that is in the folder is that one.
fn prepare(ctx: &Ctx, line: &str, dir: &Path) -> Result<Command> {
    let words = manifest::words(&paths::expand(line, ctx.env)?)?;
    let Some((program, args)) = words.split_first() else {
        bail!("the command is empty")
    };
    let local = dir.join(program);
    let mut c = Command::new(if local.is_file() {
        local.as_os_str()
    } else {
        program.as_ref()
    });
    c.args(args).current_dir(dir).env("WPM_PACKAGE_DIR", dir);
    for name in paths::TOKEN_VARIABLES {
        c.env_remove(name);
    }
    Ok(c)
}

pub fn size(bytes: u64) -> String {
    match bytes {
        0 => "size unknown".into(),
        b if b < 1024 * 1024 => format!("{:.0} KB", (b as f64 / 1024.0).max(1.0)),
        b => format!("{:.1} MB", b as f64 / 1024.0 / 1024.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_commands() {
        assert_eq!(size(0), "size unknown");
        assert_eq!(size(10), "1 KB");
        assert_eq!(size(5 * 1024 * 1024 + 1), "5.0 MB");
        assert!(shim_name("bin/Sample.exe").unwrap().starts_with("sample"));
    }

    #[test]
    fn a_percent_sign_in_a_path_is_only_a_percent_sign_in_a_command_file() {
        let text = |p: &str| shim_text(Path::new(p), true);
        assert_eq!(
            text(r"C:\100% %PATH% a&b^c\x.exe").unwrap(),
            "@echo off\r\n\"C:\\100%% %%PATH%% a&b^c\\x.exe\" %*\r\n"
        );
        for bad in [
            "C:\\a\"b\\x.exe",
            "C:\\a\r\ndel\\x.exe",
            "C:\\a\u{1b}\\x.exe",
        ] {
            for windows in [true, false] {
                assert!(shim_text(Path::new(bad), windows).is_err(), "{bad:?}");
            }
        }
    }

    #[test]
    fn a_command_is_started_without_the_token() {
        let ctx = Ctx {
            source: &crate::source::Folder("none".into()),
            home: "none".into(),
            env: &|_| None,
            build: None,
            run: true,
            say: &|_| {},
        };
        let c = prepare(&ctx, "tool.exe --setup", Path::new("folder")).unwrap();
        for name in paths::TOKEN_VARIABLES {
            // `None` is a variable that is taken away; one that is not in the list is passed on.
            assert!(
                c.get_envs().any(|(n, v)| n == name && v.is_none()),
                "{name} is passed on"
            );
        }
    }

    #[test]
    fn a_zip_that_unpacks_to_too_much_changes_nothing() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        for (tag, length) in [("v1", 10), ("v2", 1_000_000)] {
            let dir = d.path().join("source/ada/sample").join(tag);
            std::fs::create_dir_all(&dir).unwrap();
            let wpm = "name = \"sample\"\n[install]\nasset = \"a.zip\"\n";
            std::fs::write(dir.join(manifest::FILE), wpm).unwrap();
            let mut z = zip::ZipWriter::new(std::fs::File::create(dir.join("a.zip")).unwrap());
            z.start_file("tool", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(&vec![b'x'; length]).unwrap();
            z.finish().unwrap();
        }
        let ctx = Ctx {
            source: &crate::source::Folder(d.path().join("source")),
            home: d.path().to_path_buf(),
            env: &|_| None,
            build: None,
            run: false,
            say: &|_| {},
        };
        let mut state = Installed::default();
        let mut install = |tag: &str| {
            let want = Repo::parse(&format!("ada/sample@{tag}")).unwrap();
            let r = plan(&ctx, &state, &[want]).unwrap();
            apply_within(&ctx, &mut state, &r.plans[0], 10_000)
        };
        install("v1").unwrap();
        let e = install("v2").expect_err("it was installed");
        assert!(format!("{e:#}").contains("10000 bytes"), "{e:#}");
        let tool = std::fs::read(d.path().join("apps/sample/tool")).unwrap();
        assert_eq!(
            (tool.len(), state.packages["sample"].tag.as_str()),
            (10, "v1")
        );
        for dir in ["stage", "cache"] {
            let left = std::fs::read_dir(ctx.home.join(dir)).unwrap().count();
            assert_eq!(left, 0, "{dir}");
        }
    }

    #[test]
    fn folders_inside_folders() {
        assert!(within(Path::new("/a/b/c"), Path::new("/a/b")));
        assert!(within(
            Path::new(r"C:\Apps\Sample"),
            Path::new(r"c:\apps\sample")
        ));
        assert!(!within(Path::new("/a/bc"), Path::new("/a/b")));
    }

    #[test]
    fn wiping_keeps_what_it_is_told_to() {
        let d = tempfile::tempdir().unwrap();
        let keep = d.path().join("sub").join("config.toml");
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        std::fs::create_dir_all(d.path().join("other")).unwrap();
        std::fs::write(&keep, "mine").unwrap();
        std::fs::write(d.path().join("sub").join("x"), "").unwrap();
        std::fs::write(d.path().join("other").join("y"), "").unwrap();
        assert!(!wipe(d.path(), std::slice::from_ref(&keep)).unwrap());
        assert!(
            keep.exists()
                && !d.path().join("other").exists()
                && !d.path().join("sub").join("x").exists()
        );
        assert!(wipe(d.path(), &[]).unwrap());
    }
}

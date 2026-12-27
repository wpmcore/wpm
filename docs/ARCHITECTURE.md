# Architecture

wpm is one repository with several crates. Each crate has one job and the smallest set of
dependencies that job needs. The command line, the package index and the website are all Rust
and all read packages through the same code.

## Layout

```
wpm/
├── .github/               workflows/ci.yml and release.yml, dependabot.yml
├── crates/
│   ├── manifest/          wpm-manifest   the .wpm file and path rules
│   ├── core/              wpm-core       install, update, remove
│   ├── cli/               wpm-cli        the wpm command
│   ├── index/             wpm-index      planned: builds index.json for the website
│   └── web/               wpm-web        planned: the website, compiled to WebAssembly
├── docs/                  this file and other documents
├── .wpm                   wpm is a wpm package too
├── CHANGELOG.md           what changed in each version
├── Cargo.toml             the workspace: members, shared version, shared dependencies
├── rust-toolchain.toml    the version of Rust, here and in CI
└── README.md
```

## The crates

| Crate | Kind | Job | May depend on |
|---|---|---|---|
| `wpm-manifest` | library | Parse and check `.wpm`; `Repo`; `%VAR%` expansion; the rules for names, for folders that were written down and for paths inside a package; making text from outside safe to show. No network, no writes. | `anyhow`, `serde`, `toml` |
| `wpm-core` | library | The `Source` trait, GitHub, `installed.toml`, `plan` / `apply` / `remove`. | `wpm-manifest` |
| `wpm-cli` | binary `wpm` | Arguments, the printed plan, the question, exit codes. No logic of its own. | `wpm-core` |
| `wpm-index` | binary | Planned. Finds repositories with the `wpm-package` topic, reads each `.wpm` and latest release, writes `index.json`. Runs in a scheduled GitHub Action. | `wpm-manifest` |
| `wpm-web` | WebAssembly | Planned. A static site on GitHub Pages that reads `index.json`. | `wpm-manifest` |

Dependencies point one way only:

```
wpm-cli ──▶ wpm-core ──▶ wpm-manifest ◀── wpm-index
                                  ▲
                                  └────── wpm-web
```

## Rules of the layout

- A crate lives in `crates/<short-name>` and is called `wpm-<short-name>`.
- The version, edition, license and every dependency version are set once, in the root
  `Cargo.toml`. A crate writes `foo.workspace = true`.
- `wpm-manifest` must build for the browser: nothing that needs a network stack, threads or
  the file system at build time goes into it.
- Code that touches the disk or the network belongs in `wpm-core`, never in `wpm-cli`.
- Tests of a whole install run live in `crates/core/tests` and use the local `Folder` source,
  never GitHub. Tests of what the program prints run the real `wpm` and live in `crates/cli/tests`.
- `wpm-cli` writes to the terminal through its `out` module only, which cleans every line.
- A new crate is added when a new program or a new target needs it, not to split a file.

## The flow of an install

1. `wpm-cli` reads the arguments and asks `wpm-core` for a plan.
2. `plan()` asks the `Source` for the tag, the `.wpm` file and the release's files. It changes
   nothing.
   The folder is `<wpm home>/apps/<name>`. `wpm-core` picks it, and nothing in the `.wpm` file has a say in it.
   A package that wpm 0.1.1 put elsewhere moves there, and the plan holds both folders.
3. `wpm-cli` prints the plan and asks.
4. `apply()` downloads into `cache`, checks the size and the sha256, unpacks into `stage`, swaps
   the new version in, saves `installed.toml`, then runs the package's commands.

Everything wpm writes is in one folder, `%LOCALAPPDATA%\wpm` or `WPM_HOME`: `apps` holds the packages, `bin` their
commands, `cache` and `stage` what is on its way in, and `installed.toml` what is installed.

What is taken from outside on the way has limits. They are all in `crates/core/src/limits.rs`.

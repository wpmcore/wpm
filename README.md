# wpm

A package manager for the tools that make Windows better: taskbar replacements, shell tweaks, small utilities.

There is no registry. **A package is a GitHub repository with a `.wpm` file at its root**, its versions are its
releases, and what gets installed is one file of a release.

```powershell
wpm install owner/repo          # the newest release
wpm install owner/repo@v1.2.0   # one release
wpm update                      # bring everything to its newest release
wpm remove name                 # its settings stay; --purge deletes those in its folder
wpm list
wpm info owner/repo             # what it is and what installing it would do
wpm search taskbar              # repositories on GitHub with the topic wpm-package
```

Before anything changes, wpm shows what it is about to do — the file, the folder, every command the package
will run — and asks.

## Getting wpm

Download `wpm-<version>-x64.zip` from the releases, unpack `wpm.exe` somewhere and run it. Or build it:

```powershell
cargo install --git https://github.com/wpmcore/wpm wpm-cli
```

## Making a package

In the root of the repository:

```powershell
wpm init        # writes a .wpm file to fill in
wpm check       # reads it back and names any mistake
```

Then publish a release whose tag is the version (`v1.2.0`) and attach the file that `.wpm` names. Give the
repository the topic `wpm-package` so that `wpm search` finds it.

A tag is 1 to 64 characters: letters from a to z in either case, digits, `.`, `-`, `_` and `+`. It does not begin
with `.` or `-`. wpm refuses a release with any other tag, such as `release/1.2`.

### The `.wpm` file

It is TOML. Only `name` and `install.asset` are required.

```toml
name = "sample"
description = "An example package"
windows = ">=26100"
provides = ["taskbar"]
depends = ["owner/other"]

[install]
asset = "Sample-{version}-x64.zip"
bin = ["sample.exe"]
run = "sample.exe --setup"
start = "sample.exe"

[remove]
run = "sample.exe --quit"

[config]
files = ["config.toml", "%LOCALAPPDATA%\\Sample\\config.toml"]
```

| Key | Meaning |
|---|---|
| `name` | What `wpm remove` and `wpm list` call it, and the name of its folder. 1 to 64 lowercase letters, digits, `-`, `_` and `.`, beginning with a letter or digit. It cannot end in a dot or be a device name of Windows such as `nul`, and only wpm itself is called `wpm`. |
| `description` | One line. |
| `windows` | The oldest build of Windows it works on. On an older one wpm refuses to install it. |
| `provides` | Roles only one installed package can fill. Two packages that are both a `taskbar` cannot be installed together. |
| `depends` | Other packages it needs, as `owner/repo`. They are installed first, and cannot be removed while it is there. |
| `install.asset` | The file of the release to take. `{version}` is the tag without a leading `v`, `{tag}` the tag as it is. A `.zip` is unpacked; anything else is put into the folder as it is. |
| `install.path` | Not used any more: wpm picks the folder. wpm 0.1.1 cannot read a `.wpm` without it, so keep it as long as people with 0.1.1 should be able to install the package. |
| `install.strip` | How many leading folders of the zip to leave out. |
| `install.bin` | Programs inside the package that get a command of their own, in wpm's `bin` folder. The command is the program's name in lower case, without its folders and ending. That must be 1 to 64 letters (a to z), digits, `.`, `-` or `_`; it cannot begin with `.` or `-`, hold `..`, or be a device name of Windows such as `nul`. No two programs of a package can get the same command, and only wpm itself gets `wpm`, with any ending. |
| `install.run` | A command that sets the package up. wpm waits for it. |
| `install.start` | A command that starts the package. It is left running. |
| `remove.run` | A command that undoes what the package did to the system (quit, unregister, restore), run before its files go. |
| `config.files` | The user's own settings, which stay through updates and removal. Each is a file inside the package's folder, such as `config.toml` or `data\config.toml`, or a full path; neither can hold `..` or be a program of `install.bin`. A file inside the folder comes from the release only when there is none yet. `--purge` deletes the ones inside the package's folder; it leaves any other where it is and names it, so that you can delete it yourself. wpm 0.1.1 does not understand a path inside the folder: it installs the package without a word, and its next update deletes or replaces that file. |

Commands run in the folder of the package, and a program that is in that folder is the one that runs. A word
nobody knows in the file is an error, so that a typo does not pass quietly. So is a control character in any
text of the file (a line break, a tab, an escape code, a mark that turns the direction of writing).

### Trying a package before releasing it

Point wpm at a folder instead of GitHub:

```
packages/
  owner/repo/v1.0.0/.wpm
  owner/repo/v1.0.0/tool-1.0.0-x64.zip
```

```powershell
$env:WPM_SOURCE = "C:\path\to\packages"
wpm install owner/repo
```

## What wpm promises

- **It asks first.** The plan lists every command a package will run. `--yes` skips the question, not the plan.
- **It checks the file.** When GitHub publishes a sha256 for the file of a release, the download has to match it.
  The sha256 of what was installed is kept and shown by `wpm info name`.
- **The old version is touched last.** A new version is downloaded, checked and unpacked in full before the
  installed one is replaced. A broken release leaves what works alone.
- **wpm picks the folder, the package does not.** Every package goes into a folder of its own, `apps\<name>` in
  wpm's folder. If somebody else's files are in there already, wpm refuses. A zip that tries to write outside its
  folder is refused.
- **There are limits, and a package cannot raise them.** Going over one is an error, and what is installed stays
  as it was.

  | | At most |
  |---|---|
  | the file of a release | 1 GiB, and exactly the size the release says |
  | a zip, unpacked | 4 GiB |
  | entries in a zip, counting every folder it makes | 100,000 |
  | a path inside a zip | 240 characters |
  | the `.wpm` file | 64 KiB |
  | an answer from GitHub about releases or a search | 8 MiB |
  | packages that are needed by the ones you name | 64 |

- **Removal is written down at install time.** `wpm remove` works without asking GitHub, and removes a package
  even when the package's own goodbye fails.

What it does **not** promise: that a package is harmless. A package is a program from a repository you chose, and
its commands run as you. wpm shows you what they are; whether to trust the repository is your decision.

## Where things are

| | |
|---|---|
| `%LOCALAPPDATA%\wpm\installed.toml` | what is installed, and which settings packages left behind |
| `%LOCALAPPDATA%\wpm\apps\<name>` | the files of a package. One that wpm 0.1.1 installed elsewhere moves here with its next update; settings it has in the old folder stay there |
| `%LOCALAPPDATA%\wpm\bin` | the commands of packages; put it at the end of your `PATH`. Placed first, a package's command can hide a command of Windows |
| `WPM_HOME` | another folder for all of these, on this computer and not on a network |
| `GITHUB_TOKEN` or `GH_TOKEN` | lets GitHub answer more often than 60 times an hour. It is sent to `api.github.com` only, and the commands of packages do not get it |

## Not yet

- wpm cannot update itself while it runs: Windows keeps a running program's file. Download the new one.
- Releases only. There is no building from source.
- `depends` names a package, not a range of versions.

## Building

```powershell
cargo test --workspace
cargo build --release -p wpm-cli    # target\release\wpm.exe
```

The code is a workspace of small crates. [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) says what lives where.

## License

MIT. See [LICENSE](LICENSE).

# Changelog

## Unreleased

- `wpm remove --purge` no longer deletes files outside the install folder. It names the settings files it
  leaves there, so that you can delete them yourself.
- Settings left behind by a removal done with 0.1.1 have no record of which package they belong to.
  Installing that package again is refused until you move them out of the install folder.
- A `.wpm` that holds a control character, a tab, or a direction mark such as U+200F in any text value is
  now refused. The error names the key.
- Errors about a `.wpm` or an `installed.toml` that cannot be read are one line, with the number of the line
  at fault.
- `GITHUB_TOKEN` and `GH_TOKEN` stay with wpm: the commands of a package do not get them, using
  `%GITHUB_TOKEN%` or `%GH_TOKEN%` in a `.wpm` is an error, a redirect away from `api.github.com` goes without
  the token, and a token with a line break in it is no longer shown in an error.
- A redirect to an address that is not https is refused.
- What a package can make wpm download, unpack and read has limits, listed in the README. A file that is larger
  or smaller than its release says is refused, and a failed download or unpacking leaves nothing behind in
  wpm's folder.
- A release whose tag holds anything but ASCII letters, digits, `.`, `-`, `_` and `+`, begins with `.` or `-`, or is
  longer than 64 characters is refused. A package installed from such a release shows `(unknown)` as its version;
  it can be updated and removed as before.
- The name of a program in `install.bin` has to make a plain command name (see the README), no two programs of a
  package can make the same one, and no other package can take the command `wpm`. A command works from a folder
  with a `%` in its name.
- `wpm remove` and `wpm update` delete command files in wpm's own `bin` folder only, whatever `installed.toml` says.
- wpm picks the folder of every package: `apps\<name>` in wpm's own folder, `%LOCALAPPDATA%\wpm` unless `WPM_HOME`
  says otherwise. `install.path` in a `.wpm` is still accepted but no longer used, and `wpm init` does not write it.
  wpm 0.1.1 cannot install a package whose `.wpm` lacks it.
- A package that 0.1.1 installed elsewhere can still be removed. Its next update moves it to the new folder; the
  plan names both, and settings in the old folder stay there.
- `config.files` can name a file inside the package's own folder, such as `config.toml`. It stays through updates and
  removal, and `--purge` deletes it. When a package of 0.1.1 moves to the new folder, such a file is copied along. wpm
  0.1.1 does not understand such an entry: it installs the package, and its next update loses the file.
- A program of `install.bin` cannot be in `config.files`: an update would not replace it.
- The name of a package cannot end in a dot or be a device name of Windows such as `nul`. No package but wpm itself
  can be called `wpm`.
- Whatever `installed.toml` says, `wpm remove` and `wpm update` do not empty wpm's own folder, or anything in it but
  the folder of one package. A package with such a folder written down is still removed from the list, with a
  warning that names the folder.
- wpm no longer deletes, installs or copies through a link (a junction or a symbolic link). A link in a package's
  folder is removed without touching what it leads to, where removal and updates used to fail. When the folder of a
  package is a link itself, only the link is removed, and wpm says where it led; before, the folder it led to was
  emptied. The same goes for wpm's `stage` and `cache`. wpm's own folder, `apps` and `bin` can still be links.
- `WPM_HOME` cannot be a folder on a network.

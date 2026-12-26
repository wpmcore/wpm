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

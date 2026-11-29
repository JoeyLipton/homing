# Security

Homing reads what's on your screen (through the accessibility system and,
for some apps, a picture of the window) and clicks and types on your
behalf. So anything that makes it click something you didn't pick, leak
what it sees, or run something it shouldn't, is a security problem. I'd
really like to hear about it.

Some things Homing does on purpose, so you know what to expect:

- Nothing it sees leaves your computer. There's no network code at all.
- Window pictures for the overview stay in memory and are never saved.
- Usage stats are daily totals only, in `~/.local/state/homing/stats.json`.
- `homing setup` only writes the flags files it lists, and `--undo` takes
  out what it added.

## Reporting a problem

Please report it privately through
[GitHub's private vulnerability reporting](https://github.com/JoeyLipton/homing/security/advisories/new)
instead of opening a public issue. It helps to include:

- the output of `homing --version`
- your distribution and window manager
- how to make it happen

I'll reply within a week. Fixes go out in a new release and are listed in
[CHANGELOG.md](CHANGELOG.md).

## Supported versions

Only the latest release gets security fixes.

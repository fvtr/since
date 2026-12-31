# since

What changed on this computer since yesterday, and which of it could have broken `ffmpeg`.

![since yesterday, on a made-up Mac](assets/since.svg)

One command for macOS, Linux and Windows. It reads what the machine already wrote down: package receipts and logs,
installer history, the dates of apps and configs. So the first run already answers, there is nothing to set up before
things break. Most runs take less than a quarter of a second.

## install

```sh
cargo install --git https://github.com/fvtr/since
```

Or take a binary from the latest release and put it in your `PATH`. The Linux ones are static, no glibc needed. The
macOS ones aren't notarized: downloaded with a browser, macOS refuses to open them until you run
`xattr -d com.apple.quarantine since`. Files fetched with `curl` don't have that mark.

Debian has an older `since` that shows what is new in a log file. If you install both, the first one in `PATH` answers.

## examples

```sh
since                          # everything since yesterday
since "last friday"            # or 2h, 9am, dec 24 14:00, boot
since HEAD~3                   # since that commit was made
since ./last-good.log          # since that file was written
since yesterday --md           # to paste into an issue
```

`--why` says where each line comes from, `--all` folds nothing, `--json` is for scripts. `--md` leaves out the home
folder, the user name and e-mail addresses, and doesn't show lines of config files unless you add `--all`. The names of
apps, packages, launch agents and branches stay in. Read it before you post it.

## one command

![since yesterday ffmpeg](assets/command.svg)

`since yesterday ffmpeg` follows the command to what it needs and shows only the changes that could have affected it:

- the file behind the name, through links, shims and version managers
- the interpreter of a script, and the packages next to it
- the libraries it loads, and the ones those load (read from the Mach-O, ELF or PE header; the program isn't started)
- the package it belongs to, and the packages that one depends on
- its own config, `PATH`, and what now sits in front of it
- the repository you're standing in, for `make`, `npm`, `cargo` and the like

It says "could have", because that is all a date can tell you.

## what it reads

| | macOS | Linux | Windows |
|---|---|---|---|
| system | OS updates, `.pkg` installers, App Store | apt and dpkg, pacman, rpm and dnf, apk, flatpak, snap, kernel | updates, drivers, feature releases |
| packages | Homebrew, MacPorts | Homebrew | scoop, Chocolatey |
| apps | `/Applications` | with the packages | the "Installed apps" list, which is where winget and MSI end up |
| starts by itself | launch agents and daemons | systemd units, cron, autostart | Run keys, services, the Startup folder |

And on all three:

- packages and tools: npm, pnpm, bun, pip, pipx, uv, gem, cargo, go, rustup, nvm, mise and other version managers
- editor extensions: VS Code, its forks and JetBrains
- configs: shell, git, ssh, npm, docker, editors, `hosts`, and the settings, skills and MCP servers of coding agents
- `PATH`: new folders, new commands, and what hides what
- the repository around you: branch, pulls, lockfiles, build config, new `.env` files

A `~` in front of a time means it's the date of a file or falls between two runs, not a record.

## what it can't see

- Old versions, on the first run. Many sources only know what is there now. Each run leaves a small snapshot, so the
  next one can also say `4.1 -> 4.2` and show the changed lines. dpkg, pacman, apk and dnf logs have old versions from
  the start.
- Shell aliases and functions. `since` looks for programs in `PATH`.
- Things that were removed before the first run, unless a log says so.
- Anything on a server you talk to, inside containers and WSL, or in browser extensions.
- System settings (macOS `defaults`, most of the Windows registry).
- Nix, and conda packages that aren't Python.
- Files whose dates were changed on purpose. Go and look with other tools if you suspect a person.

## privacy

It never uses the network, never asks for sudo and writes nothing but its snapshots, in `~/.local/state/since`,
`~/Library/Application Support/since` or `%LOCALAPPDATA%\since`. Passwords and tokens are cut out before anything is
stored or shown, as far as they can be recognised, and files that exist to hold credentials are only compared by a
salted hash. `since --forget` deletes it all, `--no-save` doesn't write in the first place. The only programs it starts
are `git` and `rpm`, to read.

From your shell history it repeats only installs (`brew upgrade`, `npm install -g x`), and only the package names.

## neighbours

- [witr](https://github.com/pranshuparmar/witr) answers "why is this running?". Good next step when the thing that
  changed is a process.
- [which-pkg-broke](https://manpages.debian.org/which-pkg-broke), in Debian's `debian-goodies`, lists a package and
  everything it depends on by the date it was installed. If you only suspect packages, on Debian or Ubuntu, that's
  enough.
- [pkglog](https://github.com/bulletmark/pkglog) shows the package log on Linux, one package manager at a time.
- [glazepkg](https://github.com/neur0map/glazepkg) installs, upgrades and lists packages from many managers, and can
  compare snapshots. Configs and `PATH` aren't its job.
- [whatbroke](https://github.com/Dnakitare/whatbroke) asks the same question for a Mac's packages and dotfiles, and
  also works on the first run. Its daily snapshot catches removals that `since` only sees between two runs. It doesn't
  answer for one command.
- etckeeper and NixOS are the real answer, if you set them up before it broke.

## building

`cargo build --release`. Tests run on made-up machines in a temp folder; CI also installs, upgrades and removes real
packages on Ubuntu, Fedora, Arch, Alpine and Windows and checks that `since` says exactly that.

Seven direct dependencies, 34 to 38 crates in all: `jiff` (time zones), `serde_json` and `plist` (formats), `flate2` (rotated logs, snapshots), `sha2`,
and `libc` and `windows-sys` for the system calls.

## licence

MIT. The crates inside it and their licences are in [THIRD-PARTY.txt](THIRD-PARTY.txt).

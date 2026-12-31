//! Shell history, for one purpose: to say which command did it.
//!
//! Only lines that start with a known installer are looked at, and only the
//! installer, its verb and plain package names are ever repeated.

use crate::ctx::Ctx;

#[derive(Debug, Clone, PartialEq)]
pub struct Ran {
    pub at: i64,
    /// `brew upgrade ffmpeg`
    pub line: String,
    /// The sources this command can explain.
    pub src: &'static str,
}

const LAST: u64 = 2 << 20;

pub fn ran(ctx: &Ctx) -> Vec<Ran> {
    let mut found = Vec::new();
    let zsh = ctx
        .var_dir("HISTFILE")
        .unwrap_or_else(|| ctx.home(".zsh_history"));
    if let Some(text) = ctx.fs.tail(zsh, LAST) {
        found.extend(from_zsh(&text));
    }
    if let Some(text) = ctx.fs.tail(ctx.home(".bash_history"), LAST) {
        found.extend(from_bash(&text));
    }
    if let Some(text) = ctx.fs.tail(ctx.data_dir().join("fish/fish_history"), LAST) {
        found.extend(from_fish(&text));
    }
    found.retain(|r| ctx.in_window(r.at));
    found.sort_by_key(|r| r.at);
    found
}

/// `: 1700000000:12;brew upgrade`
fn from_zsh(text: &str) -> Vec<Ran> {
    text.lines()
        .filter_map(|line| {
            let (stamp, command) = line.strip_prefix(": ")?.split_once(';')?;
            let at = stamp.split(':').next()?.trim().parse().ok()?;
            installer(command, at)
        })
        .collect()
}

/// `#1700000000` on the line before, when HISTTIMEFORMAT is set.
fn from_bash(text: &str) -> Vec<Ran> {
    let mut at = None;
    let mut found = Vec::new();
    for line in text.lines() {
        if let Some(stamp) = line.strip_prefix('#').and_then(|s| s.parse::<i64>().ok()) {
            at = Some(stamp);
        } else if let Some(when) = at.take() {
            found.extend(installer(line, when));
        }
    }
    found
}

/// `- cmd: brew upgrade` and then `  when: 1700000000`.
fn from_fish(text: &str) -> Vec<Ran> {
    let mut command = None;
    let mut found = Vec::new();
    for line in text.lines() {
        if let Some(c) = line.strip_prefix("- cmd: ") {
            command = Some(c);
        } else if let Some(at) = line.trim().strip_prefix("when: ") {
            if let (Some(c), Ok(at)) = (command.take(), at.trim().parse()) {
                found.extend(installer(c, at));
            }
        }
    }
    found
}

/// Flags that take no value. What follows any other flag is left out: it may be
/// a password.
const SWITCHES: &[&str] = &[
    "-g",
    "--global",
    "--cask",
    "--casks",
    "--formula",
    "-y",
    "--yes",
    "-q",
    "--quiet",
    "-v",
    "--verbose",
    "-f",
    "--force",
    "--locked",
    "--user",
    "-U",
    "--upgrade",
    "--pre",
    "-S",
    "-Syu",
    "-Syyu",
    "-R",
    "-Rs",
    "-Rns",
    "--needed",
    "--noconfirm",
    "--no-cache",
    "--greedy",
    "--system",
    "--break-system-packages",
    "--force-reinstall",
    "--include-deps",
];

pub fn installer(command: &str, at: i64) -> Option<Ran> {
    // Anything chained after it is not this command's business.
    let command = command
        .split([';', '&', '|', '#', '<', '>', '(', ')', '`'])
        .next()?;
    let mut words = command.split_whitespace().peekable();
    while words
        .peek()
        .is_some_and(|w| matches!(*w, "sudo" | "doas" | "command" | "time" | "env"))
    {
        words.next();
    }
    let program = words.next()?;
    let rest: Vec<&str> = words.collect();
    let global = rest
        .iter()
        .any(|w| matches!(*w, "-g" | "--global" | "global"));
    let verb = rest
        .iter()
        .find(|w| !w.starts_with('-'))
        .copied()
        .unwrap_or("");
    let (src, verbs): (&'static str, &[&str]) = match program {
        "brew" => (
            "homebrew",
            &[
                "install",
                "upgrade",
                "reinstall",
                "uninstall",
                "remove",
                "rm",
                "link",
                "unlink",
                "bundle",
                "cleanup",
            ],
        ),
        "apt" | "apt-get" | "aptitude" => (
            "apt",
            &[
                "install",
                "upgrade",
                "full-upgrade",
                "dist-upgrade",
                "remove",
                "purge",
                "autoremove",
            ],
        ),
        "dnf" | "yum" | "microdnf" => (
            "rpm",
            &["install", "upgrade", "update", "remove", "distro-sync"],
        ),
        "apk" => ("apk", &["add", "upgrade", "del"]),
        "snap" => ("snap", &["install", "refresh", "remove"]),
        "flatpak" => ("flatpak", &["install", "update", "uninstall"]),
        "npm" | "pnpm" | "yarn" | "bun" if global => (
            "npm",
            &[
                "install",
                "i",
                "add",
                "update",
                "upgrade",
                "uninstall",
                "remove",
                "rm",
                "global",
            ],
        ),
        "pip" | "pip3" => ("pip", &["install", "uninstall"]),
        "pipx" => ("tools", &["install", "upgrade", "upgrade-all", "uninstall"]),
        "uv" => ("tools", &["tool", "python"]),
        "cargo" => ("cargo", &["install", "uninstall"]),
        "rustup" => ("tools", &["update", "install", "toolchain", "default"]),
        "gem" => ("gem", &["install", "update", "uninstall"]),
        "go" => ("go", &["install"]),
        "nvm" | "fnm" | "volta" | "mise" | "asdf" | "pyenv" | "rbenv" => {
            ("tools", &["install", "use", "upgrade", "global", "default"])
        }
        "port" => ("macports", &["install", "upgrade", "uninstall"]),
        "pacman" | "yay" | "paru" => {
            if !rest
                .iter()
                .any(|w| ["-S", "-R", "-U"].iter().any(|f| w.starts_with(f)))
            {
                return None;
            }
            ("pacman", &[])
        }
        _ => return None,
    };
    if !verbs.is_empty() && !verbs.contains(&verb) {
        return None;
    }
    let mut line = String::from(program);
    let mut names = 0;
    let mut value = false;
    for word in &rest {
        let is_value = std::mem::replace(
            &mut value,
            word.starts_with('-') && !word.contains('=') && !SWITCHES.contains(word),
        );
        let plain = !is_value
            && !word.starts_with('-')
            && word.len() <= 60
            && !word.starts_with(['.', '/', '~'])
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "@/._+-".contains(c))
            && crate::redact::line(word) == *word;
        let flag = matches!(
            *word,
            "-g" | "--global" | "--cask" | "-S" | "-Syu" | "-Syyu" | "-R" | "-Rs"
        );
        if flag {
            line.push(' ');
            line.push_str(word);
        } else if plain && names < 4 {
            line.push(' ');
            line.push_str(word);
            names += 1;
        }
    }
    Some(Ran { at, line, src })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_formats() {
        let want = |line: &str| {
            vec![Ran {
                at: 1_700_000_000,
                line: line.into(),
                src: "homebrew",
            }]
        };
        assert_eq!(
            from_zsh(": 1700000000:12;brew upgrade\n: 1700000001:0;ssh me@example.com\n"),
            want("brew upgrade")
        );
        assert_eq!(
            from_bash("#1700000000\nbrew upgrade ffmpeg\nls\n"),
            want("brew upgrade ffmpeg")
        );
        assert_eq!(
            from_fish("- cmd: brew upgrade\n  when: 1700000000\n"),
            want("brew upgrade")
        );
    }

    #[test]
    fn only_installers_and_only_names() {
        let line = |c: &str| installer(c, 1).map(|r| r.line);
        assert_eq!(line("ls -la"), None);
        assert_eq!(line("npm install left-pad"), None);
        assert_eq!(line("cargo build"), None);
        assert_eq!(
            line("sudo npm i -g cowsay --//registry.npmjs.org/:_authToken=hunter2"),
            Some("npm i -g cowsay".into())
        );
        assert_eq!(
            line("pip install https://u:hunter2@example.com/x.whl requests"),
            Some("pip install requests".into())
        );
        assert_eq!(
            line("brew install jq && export TOKEN=hunter2"),
            Some("brew install jq".into())
        );
        assert_eq!(line("sudo pacman -Syu"), Some("pacman -Syu".into()));
        assert_eq!(line("pacman -Qi bash"), None);
        assert_eq!(
            line("brew install ./secret-project.rb"),
            Some("brew install".into())
        );
    }
}

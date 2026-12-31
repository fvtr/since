//! What a source reports: the things that are here now, and the things that
//! are known to have happened.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// How much a change is likely to matter, most first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Os,
    Kernel,
    Shadow,
    Path,
    Runtime,
    Driver,
    Shell,
    Startup,
    // From here on: "everything else".
    Network,
    Agent,
    Project,
    Config,
    Command,
    App,
    Package,
    Extension,
    Data,
    Boot,
}

impl Kind {
    pub fn matters(self) -> bool {
        self <= Kind::Startup
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::Os => "os",
            Kind::Kernel => "kernel",
            Kind::Shadow => "shadowing",
            Kind::Path => "path",
            Kind::Runtime => "runtime",
            Kind::Driver => "driver",
            Kind::Shell => "shell",
            Kind::Startup => "startup",
            Kind::Network => "network",
            Kind::Agent => "agent",
            Kind::Project => "project",
            Kind::Config => "config",
            Kind::Command => "command",
            Kind::App => "app",
            Kind::Package => "package",
            Kind::Extension => "extension",
            Kind::Data => "data",
            Kind::Boot => "boot",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Installed,
    Updated,
    Downgraded,
    Reinstalled,
    Removed,
    Edited,
    /// It turned up in the window; whether it was there before isn't known.
    Arrived,
    /// Something that happened, like a restart.
    Happened,
}

impl Act {
    pub fn word(self) -> &'static str {
        match self {
            Act::Installed => "installed",
            Act::Updated => "updated",
            Act::Downgraded => "downgraded",
            Act::Reinstalled => "reinstalled",
            Act::Removed => "removed",
            Act::Edited => "edited",
            Act::Arrived => "installed or updated",
            Act::Happened => "happened",
        }
    }
}

/// How good the time is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sure {
    /// A record made by the program that did it.
    Exact,
    /// A record that only has the day.
    Day,
    /// The date of a file.
    File,
    /// Between two runs of `since`; the time is the later one.
    Between(i64),
}

#[derive(Clone, Debug)]
pub struct Event {
    pub at: i64,
    pub sure: Sure,
    pub src: &'static str,
    pub kind: Kind,
    pub act: Act,
    pub id: String,
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
    /// Short remarks, most useful first.
    pub notes: Vec<String>,
    /// Came along with something else.
    pub dep: bool,
    /// Lines added to and removed from a config.
    pub diff: Vec<String>,
    /// The evidence, for `--why`.
    pub why: String,
    /// Files and folders this change is about.
    pub paths: Vec<PathBuf>,
}

impl Event {
    pub fn new(src: &'static str, kind: Kind, act: Act, name: impl Into<String>, at: i64) -> Event {
        let name = name.into();
        Event {
            at,
            sure: Sure::Exact,
            src,
            kind,
            act,
            id: name.clone(),
            name,
            from: None,
            to: None,
            notes: Vec::new(),
            dep: false,
            diff: Vec::new(),
            why: String::new(),
            paths: Vec::new(),
        }
    }

    pub fn versions(mut self, from: Option<String>, to: Option<String>) -> Event {
        self.from = from.filter(|v| !v.is_empty());
        self.to = to.filter(|v| !v.is_empty());
        self
    }

    pub fn why(mut self, why: impl Into<String>) -> Event {
        self.why = why.into();
        self
    }

    pub fn sure(mut self, sure: Sure) -> Event {
        self.sure = sure;
        self
    }

    pub fn note(mut self, note: impl Into<String>) -> Event {
        let note = note.into();
        if !note.is_empty() {
            self.notes.push(note);
        }
        self
    }

    pub fn path(mut self, path: impl Into<PathBuf>) -> Event {
        self.paths.push(path.into());
        self
    }
}

/// Something installed right now.
#[derive(Clone, Debug)]
pub struct Item {
    /// Unique within its source.
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    /// The content of things without a version, to tell a rewrite from a
    /// change. Only a salted hash of it is kept.
    pub mark: Option<Vec<u8>>,
    pub kind: Kind,
    /// When it was put here, if there is any evidence.
    pub at: Option<(i64, Sure)>,
    pub act: Act,
    pub from: Option<String>,
    pub notes: Vec<String>,
    pub dep: bool,
    pub why: String,
    pub paths: Vec<PathBuf>,
}

impl Item {
    pub fn new(kind: Kind, name: impl Into<String>, version: Option<String>) -> Item {
        let name = name.into();
        Item {
            id: name.clone(),
            name,
            version: version.filter(|v| !v.is_empty()),
            mark: None,
            kind,
            at: None,
            act: Act::Arrived,
            from: None,
            notes: Vec::new(),
            dep: false,
            why: String::new(),
            paths: Vec::new(),
        }
    }

    pub fn seen(mut self, at: i64, sure: Sure) -> Item {
        self.at = Some((at, sure));
        self
    }

    pub fn why(mut self, why: impl Into<String>) -> Item {
        self.why = why.into();
        self
    }

    pub fn path(mut self, path: impl Into<PathBuf>) -> Item {
        self.paths.push(path.into());
        self
    }

    pub fn mark(mut self, content: Option<Vec<u8>>) -> Item {
        self.mark = content;
        self
    }

    pub fn into_event(self, src: &'static str) -> Option<Event> {
        let (at, sure) = self.at?;
        let act = match (&self.from, self.act) {
            (Some(_), Act::Arrived) => Act::Updated,
            (_, act) => act,
        };
        Some(Event {
            at,
            sure,
            src,
            kind: self.kind,
            act,
            id: self.id,
            name: self.name,
            from: self.from,
            to: self.version,
            notes: self.notes,
            dep: self.dep,
            diff: Vec::new(),
            why: self.why,
            paths: self.paths,
        })
    }
}

/// A config file worth remembering between runs.
#[derive(Clone, Debug)]
pub struct Watched {
    pub path: PathBuf,
    pub label: String,
    pub kind: Kind,
    /// Holds credentials: remember only that it changed, never a line of it.
    pub secret: bool,
    pub written: i64,
    /// What is compared.
    pub bytes: Vec<u8>,
    /// Lines that may be shown when they change, already redacted.
    pub show: Option<String>,
    /// Report it when its date is in the window. False for files that programs
    /// rewrite all the time: those need a snapshot to say anything.
    pub dated: bool,
}

#[derive(Default, Debug)]
pub struct Found {
    /// Remember `items` between runs. False for sources about one project.
    pub keep: bool,
    pub items: Vec<Item>,
    pub events: Vec<Event>,
    pub files: Vec<Watched>,
    /// Plain facts to compare between runs, like PATH.
    pub facts: BTreeMap<String, String>,
    /// Installer commands found in a package manager's own log.
    pub ran: Vec<crate::sources::history::Ran>,
    /// Said to the user, dim, at the end.
    pub notes: Vec<String>,
    /// The log reaches back past the start of the window. What isn't in it
    /// didn't change, whatever an old snapshot says.
    pub complete: bool,
}

impl Found {
    pub fn inventory() -> Found {
        Found {
            keep: true,
            ..Found::default()
        }
    }
}

/// Names that break other things when they change.
pub fn is_runtime(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name);
    let name = name.split(':').next().unwrap_or(name);
    let base = name.split('@').next().unwrap_or(name);
    const EXACT: &[&str] = &[
        "node",
        "nodejs",
        "npm",
        "pnpm",
        "yarn",
        "bun",
        "deno",
        "corepack",
        "python",
        "python3",
        "pypy",
        "uv",
        "pip",
        "ruby",
        "go",
        "golang",
        "golang-go",
        "rust",
        "rustc",
        "cargo",
        "rustup",
        "llvm",
        "clang",
        "lld",
        "gcc",
        "g++",
        "gcc-c++",
        "make",
        "cmake",
        "ninja",
        "openjdk",
        "java",
        "php",
        "perl",
        "perl-base",
        "lua",
        "erlang",
        "elixir",
        "ghc",
        "zig",
        "swift",
        "dotnet",
        "mono",
        "r",
        "julia",
        "git",
        "openssl",
        "libssl3",
        "libssl3t64",
        "openssl-libs",
        "openssh",
        "openssh-client",
        "curl",
        "docker",
        "docker-ce",
        "podman",
        "containerd",
        "bash",
        "zsh",
        "fish",
        "dash",
        "coreutils",
        "binutils",
        "glibc",
        "libc6",
        "musl",
        "libstdc++",
        "libstdc++6",
        "libgcc",
        "ca-certificates",
        "systemd",
        "icu4c",
        "postgresql",
        "mysql",
        "mariadb",
        "redis",
        "nginx",
        "powershell",
        "sudo",
    ];
    if EXACT.contains(&base) {
        return true;
    }
    // python3.13, nodejs22, postgresql-17, openjdk-21-jdk, gcc-14, ...
    let stem = base.trim_end_matches(|c: char| c.is_ascii_digit() || ".-".contains(c));
    if stem.len() < base.len()
        && matches!(
            stem,
            "python"
                | "nodejs"
                | "ruby"
                | "php"
                | "gcc"
                | "g++"
                | "clang"
                | "llvm"
                | "golang"
                | "postgresql"
                | "lua"
                | "perl"
                | "icu"
        )
    {
        return true;
    }
    let jdk = ["openjdk-", "java-", "jdk", "temurin", "zulu", "corretto"];
    jdk.iter().any(|j| base.starts_with(j)) && !base.contains("doc") && !base.contains("source")
}

pub fn package_kind(name: &str) -> Kind {
    if is_kernel(name) {
        Kind::Kernel
    } else if is_runtime(name) {
        Kind::Runtime
    } else {
        Kind::Package
    }
}

fn is_kernel(name: &str) -> bool {
    let name = name.split(':').next().unwrap_or(name);
    ["linux-image-", "kernel-core", "linux-modules-"]
        .iter()
        .any(|k| name.starts_with(k))
        || matches!(
            name,
            "linux" | "linux-lts" | "linux-zen" | "linux-hardened" | "kernel" | "linux-virt"
        )
}

/// Orders version strings: digits as numbers, the rest as text.
pub fn newer(a: &str, b: &str) -> std::cmp::Ordering {
    let pieces = |v: &str| -> Vec<(u64, String)> {
        let mut out = Vec::new();
        let mut rest = v;
        while !rest.is_empty() {
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let number = rest[..end].parse().unwrap_or(0);
            rest = &rest[end..];
            let end = rest
                .find(|c: char| c.is_ascii_digit())
                .unwrap_or(rest.len());
            out.push((number, rest[..end].to_string()));
            rest = &rest[end..];
        }
        out
    };
    pieces(a).cmp(&pieces(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(newer("3.10.1", "3.9"), Ordering::Greater);
        assert_eq!(newer("1.0", "1.0"), Ordering::Equal);
        assert_eq!(newer("1.2.3_1", "1.2.3"), Ordering::Greater);
        assert_eq!(newer("99999999999999999999999", ""), Ordering::Greater);
    }

    #[test]
    fn runtimes() {
        for yes in [
            "node",
            "node@22",
            "python@3.15",
            "python3.13",
            "openssl@3",
            "libssl3:amd64",
            "gcc-14",
            "openjdk-21-jdk",
            "temurin@17",
            "postgresql-17",
        ] {
            assert!(is_runtime(yes), "{yes}");
        }
        for no in [
            "x265",
            "node-red",
            "python-docs",
            "libgit2",
            "gopls",
            "ripgrep",
            "3",
        ] {
            assert!(!is_runtime(no), "{no}");
        }
    }
}

//! PATH: what is in it, what newly hides something else, which commands
//! turned up. And the last restart.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::ctx::{Ctx, Os};
use crate::model::{is_runtime, Act, Event, Found, Kind, Sure};

/// Commands whose place in PATH is remembered between runs.
const REMEMBERED: &[&str] = &[
    "node",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "bun",
    "deno",
    "python",
    "python3",
    "pip",
    "pip3",
    "uv",
    "ruby",
    "gem",
    "go",
    "rustc",
    "cargo",
    "gcc",
    "cc",
    "clang",
    "make",
    "cmake",
    "java",
    "javac",
    "php",
    "perl",
    "git",
    "ssh",
    "gpg",
    "curl",
    "openssl",
    "docker",
    "kubectl",
    "terraform",
    "aws",
    "ffmpeg",
    "psql",
    "mysql",
    "sqlite3",
    "bash",
    "zsh",
    "fish",
    "sed",
    "awk",
    "grep",
    "tar",
    "code",
];

pub fn path(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    // Terminals inside editors, tmux and virtual environments each have their
    // own PATH; only the same kind of terminal is compared with itself.
    let place = ctx.var("TERM_PROGRAM").unwrap_or("terminal");
    // With a folder missing it can't be compared either.
    if ctx.silent.is_empty()
        && ctx.var("VIRTUAL_ENV").is_none()
        && ctx.var("CONDA_PREFIX").is_none()
    {
        let dirs: Vec<String> = ctx
            .path
            .iter()
            .filter(|d| !temporary(ctx, d))
            .map(|d| ctx.short(d))
            .collect();
        found
            .facts
            .insert(format!("PATH in {place}"), dirs.join("\n"));
        for name in REMEMBERED {
            if let Some(hit) = find(ctx, name).into_iter().next() {
                if hit.parent().is_some_and(|d| !temporary(ctx, d)) {
                    found
                        .facts
                        .insert(format!("{name} in {place}"), ctx.short(hit));
                }
            }
        }
    }
    shadows(ctx, &mut found);
    commands(ctx, &mut found);
    found
}

fn temporary(ctx: &Ctx, dir: &Path) -> bool {
    let text = dir.to_string_lossy();
    text.contains("node_modules")
        || text.contains(".venv")
        || text.starts_with("/tmp/")
        || text.starts_with("/private/tmp/")
        || text.starts_with("/var/folders/")
        || (dir.starts_with(&ctx.cwd) && ctx.cwd != ctx.home)
        || (text.contains("fnm_multishells"))
}

/// Every file a shell would accept for this command, in PATH order. Copies of
/// the same file (through links) are listed once.
pub fn find(ctx: &Ctx, name: &str) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let index = programs(ctx);
    let mut places: Vec<(usize, usize, &PathBuf)> = Vec::new();
    for (order, candidate) in spellings(ctx, name).into_iter().enumerate() {
        let key = if ctx.os == Os::Windows {
            candidate.to_lowercase()
        } else {
            candidate
        };
        for (folder, path) in index.get(&key).into_iter().flatten() {
            places.push((*folder, order, path));
        }
    }
    places.sort();
    let mut done = None;
    for (folder, _, path) in places {
        if done == Some(folder) {
            continue;
        }
        {
            let Some(stat) = ctx.fs.stat(path) else {
                continue;
            };
            if !stat.is_file || !stat.executable {
                continue;
            }
            let real = ctx.fs.canonical(path).unwrap_or_else(|| path.clone());
            if !seen.contains(&real) {
                seen.push(real);
                hits.push(path.clone());
            }
            done = Some(folder);
        }
    }
    hits
}

/// One listing per folder instead of a question per name, folder and suffix.
fn programs(ctx: &Ctx) -> &HashMap<String, Vec<(usize, PathBuf)>> {
    ctx.programs.get_or_init(|| {
        let mut index: HashMap<String, Vec<(usize, PathBuf)>> = HashMap::new();
        for (i, dir) in ctx.path.iter().enumerate() {
            for entry in ctx.fs.list(dir) {
                if entry.is_dir {
                    continue;
                }
                let name = if ctx.os == Os::Windows {
                    entry.name.to_lowercase()
                } else {
                    entry.name
                };
                index.entry(name).or_default().push((i, entry.path));
            }
        }
        index
    })
}

fn spellings(ctx: &Ctx, name: &str) -> Vec<String> {
    if ctx.os != Os::Windows {
        return vec![name.to_string()];
    }
    let exts = ctx.var("PATHEXT").unwrap_or(".COM;.EXE;.BAT;.CMD");
    let lower = name.to_lowercase();
    let mut all: Vec<String> = Vec::new();
    if exts
        .split(';')
        .any(|e| !e.is_empty() && lower.ends_with(&e.to_lowercase()))
    {
        all.push(name.to_string());
    }
    all.extend(
        exts.split(';')
            .chain([".ps1"])
            .filter(|e| !e.is_empty())
            .map(|e| format!("{name}{}", e.to_lowercase())),
    );
    all
}

fn command_name(ctx: &Ctx, file: &str) -> Option<String> {
    if ctx.os != Os::Windows {
        return Some(file.to_string());
    }
    let lower = file.to_lowercase();
    let (stem, ext) = lower.rsplit_once('.')?;
    matches!(ext, "exe" | "cmd" | "bat" | "com" | "ps1").then(|| stem.to_string())
}

/// The same name in several PATH folders, where the first one is new.
fn shadows(ctx: &Ctx, found: &mut Found) {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut names: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for dir in &ctx.path {
        // /bin and /usr/bin are one folder on most Linux systems.
        let real = ctx.fs.canonical(dir).unwrap_or_else(|| dir.clone());
        if dirs.contains(&real) || temporary(ctx, dir) {
            continue;
        }
        dirs.push(real);
        for entry in ctx.fs.list(dir) {
            if entry.is_dir {
                continue;
            }
            if let Some(name) = command_name(ctx, &entry.name) {
                let hits = names.entry(name).or_default();
                if hits.last().is_none_or(|l| l.parent() != Some(dir)) {
                    hits.push(entry.path);
                }
            }
        }
    }
    // By the folder the new file really lives in, so python3, pip3 and idle3
    // are one piece of news.
    let mut groups: BTreeMap<PathBuf, Vec<(String, PathBuf, PathBuf, i64)>> = BTreeMap::new();
    for (name, hits) in names {
        let [first, rest @ ..] = &hits[..] else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        let Some(link) = ctx.fs.stat_link(first).filter(|s| ctx.in_window(s.arrived)) else {
            continue;
        };
        let Some(real) = ctx.fs.canonical(first) else {
            continue;
        };
        let usable = |p: &Path| ctx.fs.stat(p).is_some_and(|s| s.is_file && s.executable);
        if !usable(first) {
            continue;
        }
        let Some(hidden) = rest
            .iter()
            .find(|p| usable(p) && ctx.fs.canonical(p).is_some_and(|c| c != real))
        else {
            continue;
        };
        // Both new: one was not in front of an old one.
        if ctx
            .fs
            .stat_link(hidden)
            .is_none_or(|s| ctx.in_window(s.arrived))
        {
            continue;
        }
        let home = real.parent().map(Path::to_path_buf).unwrap_or_default();
        groups
            .entry(home)
            .or_default()
            .push((name, first.clone(), hidden.clone(), link.arrived));
    }
    for (_, mut group) in groups {
        group.sort_by_key(|(name, ..)| (!is_runtime(name), name.len(), name.clone()));
        let (name, first, hidden, at) = group[0].clone();
        let mut event = Event::new("path", Kind::Shadow, Act::Arrived, &name, at)
            .sure(Sure::File)
            .note(format!("in front of {}", place(ctx, &hidden)))
            .why(format!(
                "{} is newer than {} and comes first in PATH",
                ctx.short(&first),
                ctx.short(&hidden)
            ));
        if group.len() > 1 {
            let more = group.len() - 1;
            let word = if more == 1 { "command" } else { "commands" };
            event.notes.push(format!("and {more} more {word}"));
        }
        for (_, first, _, _) in &group {
            event.paths.extend(ctx.fs.canonical(first));
            event.paths.push(first.clone());
        }
        found.events.push(event);
    }
}

/// `~/.nvm (22.4.1)` for `~/.nvm/versions/node/v22.4.1/bin/node`.
pub fn place(ctx: &Ctx, program: &Path) -> String {
    let full = ctx.short(program);
    let slashes = full.replace('\\', "/");
    for mark in [
        "/versions/node/",
        "/versions/",
        "/toolchains/",
        "/node-versions/",
    ] {
        if let Some((manager, rest)) = slashes.split_once(mark) {
            let version = rest.split('/').next().unwrap_or("").trim_start_matches('v');
            if manager.contains("/.") && !version.is_empty() {
                return format!("{manager} ({version})");
            }
        }
    }
    full
}

/// New or changed programs in the PATH folders people and scripts drop things
/// into. The ones a package manager put there are dropped later.
fn commands(ctx: &Ctx, found: &mut Found) {
    for dir in &ctx.path {
        let text = dir.to_string_lossy();
        let system = [
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
            "/System",
            "/Library/Apple",
            "/snap",
            "/var/run",
            "/usr/games",
            "/run/current-system",
            "/nix",
        ]
        .iter()
        .any(|s| dir.starts_with(s));
        let windows = ctx.os == Os::Windows
            && (text.to_lowercase().starts_with(r"c:\windows")
                || text.to_lowercase().contains(r"\windowsapps"));
        if system || windows || temporary(ctx, dir) {
            continue;
        }
        // On Windows npm puts x, x.cmd and x.ps1 right next to its packages.
        let npm = ctx.os == Os::Windows && ctx.fs.exists(dir.join("node_modules"));
        let mut seen = HashSet::new();
        for entry in ctx.fs.list(dir) {
            let Some(name) = command_name(ctx, &entry.name) else {
                continue;
            };
            if npm && !entry.name.to_lowercase().ends_with(".exe") {
                continue;
            }
            let Some(stat) = ctx.fs.stat_link(&entry.path) else {
                continue;
            };
            if stat.is_dir || !stat.executable || !ctx.in_window(stat.arrived) {
                continue;
            }
            let real = ctx.fs.canonical(&entry.path);
            let managed = real.as_ref().is_some_and(|r| {
                let r = r.to_string_lossy().replace('\\', "/");
                [
                    "/Cellar/",
                    "/Caskroom/",
                    "/node_modules/",
                    "/scoop/",
                    "/chocolatey/",
                ]
                .iter()
                .any(|m| r.contains(m))
            });
            let old_shim = name.starts_with('.') || entry.name.ends_with('~');
            if managed || old_shim {
                continue;
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            let mut event = Event::new("command", Kind::Command, Act::Arrived, &name, stat.arrived)
                .sure(Sure::File)
                .note(format!("in {}", ctx.short(dir)))
                .why(format!("date of {}", ctx.short(&entry.path)))
                .path(&entry.path);
            event.id = entry.path.display().to_string();
            event.paths.extend(real);
            found.events.push(event);
        }
    }
}

pub fn boot(ctx: &Ctx) -> Found {
    let mut found = Found::default();
    if let Some(at) = boot_time(ctx).filter(|at| ctx.in_window(*at)) {
        found.events.push(
            Event::new("boot", Kind::Boot, Act::Happened, "restarted", at)
                .why("the system's own start time"),
        );
    }
    found
}

pub fn boot_time(ctx: &Ctx) -> Option<i64> {
    if ctx.os == Os::Linux {
        let stat = ctx.fs.text("/proc/stat")?;
        let line = stat.lines().find_map(|l| l.strip_prefix("btime "))?;
        return line.trim().parse().ok();
    }
    if !ctx.live {
        return None;
    }
    system_boot_time(ctx.now)
}

#[cfg(target_os = "macos")]
fn system_boot_time(_now: i64) -> Option<i64> {
    let mut time = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    let mut size = std::mem::size_of::<libc::timeval>();
    // SAFETY: the buffer is a timeval and `size` is its size.
    let ok = unsafe {
        libc::sysctlbyname(
            c"kern.boottime".as_ptr(),
            std::ptr::from_mut(&mut time).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (ok == 0 && time.tv_sec > 0).then_some(time.tv_sec)
}

#[cfg(windows)]
fn system_boot_time(now: i64) -> Option<i64> {
    // SAFETY: no arguments, no failure.
    let up = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    Some(now - i64::try_from(up / 1000).ok()?)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system_boot_time(_now: i64) -> Option<i64> {
    None
}

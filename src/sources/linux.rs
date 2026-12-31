//! Linux: what apt, dpkg, pacman, rpm, apk, flatpak and snap wrote down,
//! systemd units, cron, `/etc`, the kernel.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::civil::DateTime;

use super::history::{installer, Ran};
use crate::ctx::{Ctx, Os};
use crate::model::{newer, package_kind, Act, Event, Found, Item, Kind, Sure};

/// A log and its rotated copies, newest first, as far back as the window goes.
/// `true` when there is an older one that wasn't read.
fn logs(ctx: &Ctx, dir: &str, stem: &str) -> (Vec<(PathBuf, String)>, bool) {
    let mut found = Vec::new();
    let mut older = false;
    for entry in ctx.fs.list(dir) {
        let rest = match entry.name.strip_prefix(stem) {
            Some(rest) if rest.is_empty() || rest.starts_with(['.', '-']) => rest,
            _ => continue,
        };
        // Written before the window: nothing in it can be inside.
        let Some(stat) = ctx.fs.stat(&entry.path) else {
            continue;
        };
        if stat.written < ctx.start {
            older |= stat.size > 0;
            continue;
        }
        let text = if rest.ends_with(".gz") {
            ctx.fs.read(&entry.path).map(|b| gunzip(&b))
        } else if rest.ends_with(".xz") || rest.ends_with(".zst") {
            None
        } else {
            ctx.fs.tail(&entry.path, 32 << 20)
        };
        if let Some(text) = text {
            found.push((entry.path, text));
        }
    }
    (found, older)
}

pub fn gunzip(bytes: &[u8]) -> String {
    let mut out = Vec::new();
    // Keeps what could be read from a damaged file. 64 MB is a very long log.
    let _ = flate2::read::MultiGzDecoder::new(bytes)
        .take(64 << 20)
        .read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

/// `2026-12-24 14:00:05` in the machine's zone.
fn local(ctx: &Ctx, day: &str, time: &str) -> Option<i64> {
    let stamp: DateTime = format!("{day}T{time}").parse().ok()?;
    let zoned = ctx.tz.to_zoned_datetime(stamp).ok()?;
    Some(zoned.timestamp().as_second())
}

fn known(version: &str) -> Option<String> {
    (!version.is_empty() && version != "<none>").then(|| version.to_string())
}

/// Debian and Ubuntu. dpkg.log has every change with old and new versions;
/// apt's history has the command and says what came along by itself.
pub fn dpkg(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    if ctx.os != Os::Linux || !ctx.fs.exists("/var/lib/dpkg/status") {
        return found;
    }
    let mut automatic = HashSet::new();
    for (_, text) in logs(ctx, "/var/log/apt", "history.log").0 {
        apt_history(ctx, &text, &mut automatic, &mut found.ran);
    }
    let (logs, older) = logs(ctx, "/var/log", "dpkg.log");
    found.complete = older;
    for (path, text) in &logs {
        let mut first = text.lines().next().unwrap_or("").split(' ');
        let first = first.next().zip(first.next());
        found.complete |= first
            .and_then(|(day, time)| local(ctx, day, time))
            .is_some_and(|at| at < ctx.start);
        dpkg_log(ctx, path, text, &automatic, &mut found.events);
    }
    let have_log = ctx.fs.exists("/var/log/dpkg.log");
    let status = ctx.fs.text("/var/lib/dpkg/status").unwrap_or_default();
    for package in status.split("\n\n") {
        let field = |name: &str| {
            package
                .lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix(": "))
        };
        let (Some(name), Some(version)) = (field("Package"), field("Version")) else {
            continue;
        };
        if !field("Status").is_some_and(|s| s.ends_with(" installed")) {
            continue;
        }
        let mut item = Item::new(package_kind(name), name, Some(version.to_string()));
        if let Some(arch) = field("Architecture").filter(|_| field("Multi-Arch") == Some("same")) {
            item.id = format!("{name}:{arch}");
        }
        item.why = "/var/lib/dpkg/status".into();
        // Images are often built with the logs thrown away.
        if !have_log {
            let list = format!("/var/lib/dpkg/info/{}.list", item.id);
            if let Some(stat) = ctx.fs.stat(&list) {
                item.at = Some((stat.written, Sure::File));
                item.why = format!("date of {list}");
            }
        }
        found.items.push(item);
    }
    found
}

/// `2026-12-24 14:00:05 upgrade libx265-199:amd64 3.5-2 3.6-1`
fn dpkg_log(
    ctx: &Ctx,
    path: &Path,
    text: &str,
    automatic: &HashSet<String>,
    events: &mut Vec<Event>,
) {
    for line in text.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        let [day, time, verb, package, old, new] = words[..] else {
            continue;
        };
        let act = match verb {
            "install" => Act::Installed,
            "upgrade" if old == new => Act::Reinstalled,
            "upgrade"
                if newer(strip_epoch(new), strip_epoch(old)).is_lt()
                    && epoch(new) <= epoch(old) =>
            {
                Act::Downgraded
            }
            "upgrade" => Act::Updated,
            "remove" | "purge" => Act::Removed,
            _ => continue,
        };
        let Some(at) = local(ctx, day, time).filter(|at| ctx.in_window(*at)) else {
            continue;
        };
        let name = package.split(':').next().unwrap_or(package);
        let to = if act == Act::Removed {
            None
        } else {
            known(new)
        };
        let from = if act == Act::Reinstalled {
            None
        } else {
            known(old)
        };
        // Purging something that was removed earlier.
        if act == Act::Removed && from.is_none() {
            continue;
        }
        let mut event = Event::new("apt", package_kind(name), act, name, at)
            .versions(from, to)
            .why(path.display().to_string());
        event.id = package.to_string();
        event.dep = automatic.contains(name);
        events.push(event);
    }
}

fn epoch(version: &str) -> u64 {
    version
        .split_once(':')
        .and_then(|(e, _)| e.parse().ok())
        .unwrap_or(0)
}

fn strip_epoch(version: &str) -> &str {
    version.split_once(':').map_or(version, |(_, v)| v)
}

/// Blocks of `Start-Date:`, `Commandline:`, `Install: a:amd64 (1.0, automatic), ...`.
fn apt_history(ctx: &Ctx, text: &str, automatic: &mut HashSet<String>, ran: &mut Vec<Ran>) {
    let mut at = None;
    for line in text.lines() {
        if let Some(date) = line.strip_prefix("Start-Date: ") {
            let mut words = date.split_whitespace();
            at = words
                .next()
                .zip(words.next())
                .and_then(|(d, t)| local(ctx, d, t))
                .filter(|at| ctx.in_window(*at));
        }
        let Some(at) = at else { continue };
        if let Some(command) = line.strip_prefix("Commandline: ") {
            if let Some(found) = installer(command, at) {
                ran.push(found);
            } else if command.contains("unattended-upgrade") {
                ran.push(Ran {
                    at,
                    line: "unattended-upgrade".into(),
                    src: "apt",
                });
            }
        } else if let Some(list) = line.strip_prefix("Install: ") {
            for part in list.split("), ") {
                if part.contains(", automatic") {
                    let name = part.split([':', ' ']).next().unwrap_or("");
                    automatic.insert(name.to_string());
                }
            }
        }
    }
}

/// `[2026-12-24T14:00:05+0100] [ALPM] upgraded x265 (3.6-1 -> 4.0-1)`
pub fn pacman(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let local_db = "/var/lib/pacman/local";
    if ctx.os != Os::Linux || !ctx.fs.exists(local_db) {
        return found;
    }
    let (logs, older) = logs(ctx, "/var/log", "pacman.log");
    found.complete = older;
    for (path, text) in logs {
        pacman_log(ctx, &path, &text, &mut found);
    }
    for entry in ctx.fs.dirs(local_db) {
        // name-version-release
        let mut parts = entry.name.rsplitn(3, '-');
        let (Some(rel), Some(ver), Some(name)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        found.items.push(
            Item::new(package_kind(name), name, Some(format!("{ver}-{rel}")))
                .why(entry.path.display().to_string()),
        );
    }
    found
}

fn pacman_log(ctx: &Ctx, path: &Path, text: &str, found: &mut Found) {
    for line in text.lines() {
        let Some((stamp, rest)) = line.strip_prefix('[').and_then(|l| l.split_once("] ")) else {
            continue;
        };
        let Some(at) = pacman_time(ctx, stamp) else {
            continue;
        };
        if !ctx.in_window(at) {
            found.complete |= at < ctx.start;
            continue;
        }
        if let Some(command) = rest.strip_prefix("[PACMAN] Running ") {
            found.ran.extend(installer(command.trim_matches('\''), at));
            continue;
        }
        let Some(rest) = rest.strip_prefix("[ALPM] ") else {
            continue;
        };
        let Some((verb, (name, versions))) = rest
            .split_once(' ')
            .and_then(|(v, r)| Some((v, r.split_once(' ')?)))
        else {
            continue;
        };
        let versions = versions.trim_matches(['(', ')']);
        let (from, to) = match versions.split_once(" -> ") {
            Some((a, b)) => (known(a), known(b)),
            None => (None, known(versions)),
        };
        let (act, from, to) = match verb {
            "installed" => (Act::Installed, None, to),
            "upgraded" => (Act::Updated, from, to),
            "downgraded" => (Act::Downgraded, from, to),
            "reinstalled" => (Act::Reinstalled, None, to),
            "removed" => (Act::Removed, to, None),
            _ => continue,
        };
        found.events.push(
            Event::new("pacman", package_kind(name), act, name, at)
                .versions(from, to)
                .why(path.display().to_string()),
        );
    }
}

/// `2026-12-24T14:00:05+0100`, or `2026-12-24 14:00` from pacman before 5.2.
fn pacman_time(ctx: &Ctx, stamp: &str) -> Option<i64> {
    if let Some((day, time)) = stamp.split_once(' ') {
        return local(ctx, day, &format!("{time}:00"));
    }
    let (time, zone) = stamp.split_at_checked(19)?;
    let (sign, digits) = zone.split_at_checked(1)?;
    let (h, m) = digits.split_at_checked(2)?;
    let full = format!("{time}{sign}{h}:{m}");
    let ts: jiff::Timestamp = full.parse().ok()?;
    Some(ts.as_second())
}

/// Fedora, RHEL, openSUSE: the rpm database knows when each package came.
pub fn rpm(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let has_db = ["/usr/lib/sysimage/rpm", "/var/lib/rpm"]
        .iter()
        .any(|d| !ctx.fs.list(d).is_empty());
    if ctx.os != Os::Linux || !has_db || ctx.fs.exists("/var/lib/dpkg/status") {
        return found;
    }
    let format = "%{INSTALLTIME} %{NAME} %{VERSION}-%{RELEASE} %{ARCH}\n";
    let Some(list) = ctx.run("rpm", &["-qa", "--qf", format], Duration::from_secs(3)) else {
        found.notes.push("rpm: the database didn't answer".into());
        found.keep = false;
        return found;
    };
    let mut old = HashMap::new();
    for (_, text) in logs(ctx, "/var/log", "dnf.rpm.log").0 {
        dnf_log(ctx, &text, &mut old, &mut found.events);
    }
    let mut left = Vec::new();
    for (_, text) in logs(ctx, "/var/log", "dnf5.log").0 {
        left.extend(dnf5_log(ctx, &text));
    }
    for line in list.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        let [at, name, version, arch] = words[..] else {
            continue;
        };
        let Ok(at) = at.parse::<i64>() else { continue };
        if name == "gpg-pubkey" {
            continue;
        }
        let mut item = Item::new(package_kind(name), name, Some(version.to_string()))
            .seen(at, Sure::Exact)
            .why("the rpm database (rpm -qa --last)");
        item.id = format!(
            "{name}.{arch} {}",
            if is_multi(name) { version } else { "" }
        )
        .trim_end()
        .to_string();
        // The old package leaves after the new one is in place.
        if !is_multi(name) {
            left.retain(|(_, n, v, a)| {
                let same = n == name && a == arch;
                if same {
                    old.entry(format!("{name}.{arch}")).or_insert(v.clone());
                }
                !same
            });
        }
        item.from = old
            .get(&format!("{name}.{arch}"))
            .filter(|v| *v != version)
            .cloned();
        found.items.push(item);
    }
    for (at, name, version, arch) in left {
        let mut event = Event::new("rpm", package_kind(&name), Act::Removed, &name, at)
            .versions(Some(version), None)
            .why("/var/log/dnf5.log");
        event.id = format!("{name}.{arch}");
        found.events.push(event);
    }
    found
}

/// What left, oldest first:
/// `2026-12-24T14:00:05+0000 [9] INFO RPM callback uninstall start "tree-0:2.3.1-2.fc45.x86_64" total 9`
fn dnf5_log(ctx: &Ctx, text: &str) -> Vec<(i64, String, String, String)> {
    text.lines()
        .filter_map(|line| {
            let (head, rest) = line.split_once("RPM callback uninstall start \"")?;
            let at = pacman_time(ctx, head.split_whitespace().next()?)?;
            let (name, version, arch) = nevra(rest.split('"').next()?)?;
            ctx.in_window(at).then_some((at, name, version, arch))
        })
        .collect()
}

/// Several kernels are installed next to each other.
fn is_multi(name: &str) -> bool {
    name.starts_with("kernel")
}

/// `2026-12-24T14:00:05+0000 SUBDEBUG Upgraded: x265-libs-3.5-2.fc40.x86_64`
fn dnf_log(ctx: &Ctx, text: &str, old: &mut HashMap<String, String>, events: &mut Vec<Event>) {
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let (Some(stamp), Some(_level), Some(verb), Some(package)) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            continue;
        };
        let Some(at) = pacman_time(ctx, stamp).filter(|at| ctx.in_window(*at)) else {
            continue;
        };
        let Some((name, version, arch)) = nevra(package) else {
            continue;
        };
        match verb {
            // "Upgraded" is the old package on its way out.
            "Upgraded:" | "Downgraded:" => {
                old.entry(format!("{name}.{arch}")).or_insert(version);
            }
            "Erase:" | "Removed:" => {
                let mut event = Event::new("rpm", package_kind(&name), Act::Removed, &name, at)
                    .versions(Some(version), None)
                    .why("/var/log/dnf.rpm.log");
                event.id = format!("{name}.{arch}");
                events.push(event);
            }
            _ => {}
        }
    }
}

/// `x265-libs-3.5-2.fc40.x86_64` -> name, `3.5-2.fc40`, arch
fn nevra(package: &str) -> Option<(String, String, String)> {
    let (rest, arch) = package.rsplit_once('.')?;
    let mut parts = rest.rsplitn(3, '-');
    let (release, version, name) = (parts.next()?, parts.next()?, parts.next()?);
    let version = version.split_once(':').map_or(version, |(_, v)| v);
    Some((name.into(), format!("{version}-{release}"), arch.into()))
}

/// Alpine.
pub fn apk(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let db = ["/lib/apk/db/installed", "/usr/lib/apk/db/installed"]
        .iter()
        .find_map(|p| ctx.fs.text(p));
    let Some(db) = db.filter(|_| ctx.os == Os::Linux) else {
        return found;
    };
    for package in db.split("\n\n") {
        let field = |name: &str| package.lines().find_map(|l| l.strip_prefix(name));
        if let (Some(name), Some(version)) = (field("P:"), field("V:")) {
            found.items.push(
                Item::new(package_kind(name), name, Some(version.to_string()))
                    .why("the apk database"),
            );
        }
    }
    let (logs, older) = logs(ctx, "/var/log", "apk.log");
    found.complete = older;
    for (path, text) in logs {
        apk_log(ctx, &path, &text, &mut found);
    }
    found
}

/// A header with the command and its time, then
/// `(1/3) Upgrading musl (1.2.4-r1 -> 1.2.5-r0)`.
fn apk_log(ctx: &Ctx, path: &Path, text: &str, found: &mut Found) {
    let mut at = None;
    for line in text.lines() {
        if let Some((command, time)) = line
            .strip_prefix("Running `")
            .and_then(|l| l.rsplit_once("` at "))
        {
            at = apk_time(ctx, time.trim());
            found.complete |= at.is_some_and(|at| at < ctx.start);
            at = at.filter(|at| ctx.in_window(*at));
            if let Some(at) = at {
                found.ran.extend(installer(command, at));
            }
            continue;
        }
        let Some(at) = at else { continue };
        let Some((_, step)) = line.strip_prefix('(').and_then(|l| l.split_once(") ")) else {
            continue;
        };
        let mut words = step.splitn(3, ' ');
        let (Some(verb), Some(name), Some(versions)) = (words.next(), words.next(), words.next())
        else {
            continue;
        };
        let versions = versions.trim_matches(['(', ')']);
        let (from, to) = match versions.split_once(" -> ") {
            Some((a, b)) => (known(a), known(b)),
            None => (None, known(versions)),
        };
        let (act, from, to) = match verb {
            "Installing" => (Act::Installed, None, to),
            "Upgrading" => (Act::Updated, from, to),
            "Downgrading" => (Act::Downgraded, from, to),
            "Reinstalling" => (Act::Reinstalled, None, to),
            "Purging" => (Act::Removed, to, None),
            _ => continue,
        };
        found.events.push(
            Event::new("apk", package_kind(name), act, name, at)
                .versions(from, to)
                .why(path.display().to_string()),
        );
    }
}

fn apk_time(ctx: &Ctx, text: &str) -> Option<i64> {
    let text = text.replace(' ', "T");
    if let Ok(ts) = text.parse::<jiff::Timestamp>() {
        return Some(ts.as_second());
    }
    pacman_time(ctx, &text).or_else(|| {
        let (day, time) = text.split_once('T')?;
        local(ctx, day, time)
    })
}

pub fn flatpak(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    for base in [
        PathBuf::from("/var/lib/flatpak"),
        ctx.data_dir().join("flatpak"),
    ] {
        for app in ctx.fs.dirs(base.join("app")) {
            let active = app.path.join("current/active");
            let Some(stat) = ctx
                .fs
                .stat(active.join("deploy"))
                .or_else(|| ctx.fs.stat(&active))
            else {
                continue;
            };
            let version = ["metainfo", "appdata"].iter().find_map(|dir| {
                let dir = active.join("files/share").join(dir);
                let file = ctx
                    .fs
                    .list(dir)
                    .into_iter()
                    .find(|f| f.name.ends_with(".xml"))?;
                let text = ctx.fs.text(file.path)?;
                let release = &text[text.find("<release ")?..];
                let start = release.find("version=\"")? + 9;
                Some(release[start..].split('"').next()?.to_string())
            });
            found.items.push(
                Item::new(Kind::App, &app.name, version)
                    .seen(stat.arrived, Sure::File)
                    .path(&app.path)
                    .why(format!("date of {}", ctx.short(&active))),
            );
        }
    }
    found
}

pub fn snap(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let mut snaps: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for file in ctx.fs.list("/var/lib/snapd/snaps") {
        let Some((name, rev)) = file
            .name
            .strip_suffix(".snap")
            .and_then(|n| n.rsplit_once('_'))
        else {
            continue;
        };
        if let Some(stat) = ctx.fs.stat(&file.path) {
            snaps
                .entry(name.into())
                .or_default()
                .push((stat.arrived, rev.into()));
        }
    }
    for (name, mut revs) in snaps {
        revs.sort();
        let version = |rev: &str| {
            let yaml = ctx.fs.text(format!("/snap/{name}/{rev}/meta/snap.yaml"))?;
            let line = yaml.lines().find_map(|l| l.strip_prefix("version:"))?;
            Some(line.trim().trim_matches(['\'', '"']).to_string())
        };
        let Some((at, rev)) = revs.last() else {
            continue;
        };
        let mut item = Item::new(
            package_kind(&name),
            &name,
            version(rev).or(Some(format!("rev {rev}"))),
        )
        .seen(*at, Sure::File)
        .path(format!("/snap/{name}"))
        .why(format!("date of /var/lib/snapd/snaps/{name}_{rev}.snap"));
        if revs.len() > 1 {
            let old = &revs[revs.len() - 2].1;
            item.from = version(old).or(Some(format!("rev {old}")));
        }
        found.items.push(item);
    }
    found
}

pub fn startup(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let config = ctx.config_dir();
    for (dir, what) in [
        (PathBuf::from("/etc/systemd/system"), "systemd unit"),
        ("/etc/systemd/user".into(), "systemd user unit"),
        (config.join("systemd/user"), "systemd user unit"),
        (config.join("autostart"), "starts with the desktop"),
        ("/etc/xdg/autostart".into(), "starts with the desktop"),
        ("/etc/cron.d".into(), "cron"),
        ("/etc/cron.hourly".into(), "cron"),
        ("/etc/cron.daily".into(), "cron"),
        ("/etc/cron.weekly".into(), "cron"),
        ("/etc/init.d".into(), "init script"),
    ] {
        for entry in ctx.fs.list(&dir) {
            if entry.name.starts_with('.') {
                continue;
            }
            if entry.is_dir {
                // multi-user.target.wants/x.service is a link made by `enable`.
                for unit in ctx.fs.list(&entry.path) {
                    let what =
                        if entry.name.ends_with(".wants") || entry.name.ends_with(".requires") {
                            "enabled"
                        } else {
                            "override"
                        };
                    let name = if what == "enabled" {
                        unit.name.clone()
                    } else {
                        format!("{}/{}", entry.name, unit.name)
                    };
                    start(ctx, &name, unit.path, what, &mut found);
                }
            } else {
                let name = entry.name.trim_end_matches(".desktop");
                start(ctx, name, entry.path, what, &mut found);
            }
        }
    }
    // A unit that is new and enabled is one change.
    let new: HashSet<String> = found
        .items
        .iter()
        .filter(|i| i.notes[0] != "enabled" && i.at.is_some_and(|(at, _)| ctx.in_window(at)))
        .map(|i| i.name.clone())
        .collect();
    found
        .items
        .retain(|i| i.notes[0] != "enabled" || !new.contains(&i.name));
    found
}

fn start(ctx: &Ctx, name: &str, path: PathBuf, what: &str, found: &mut Found) {
    let Some(stat) = ctx.fs.stat_link(&path) else {
        return;
    };
    let mut item = Item::new(Kind::Startup, name, None)
        .seen(stat.arrived, Sure::File)
        .mark(ctx.fs.read(&path))
        .path(&path)
        .why(format!("date of {}", ctx.short(&path)));
    item.id = path.display().to_string();
    item.notes.push(what.into());
    found.items.push(item);
}

/// Anything else edited under /etc.
pub fn etc(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    walk_etc(ctx, Path::new("/etc"), 0, &mut found);
    found
}

fn walk_etc(ctx: &Ctx, dir: &Path, depth: usize, found: &mut Found) {
    for entry in ctx.fs.list(dir) {
        if entry.is_link || generated(&entry.path) {
            continue;
        }
        if entry.is_dir {
            if depth < 3 {
                walk_etc(ctx, &entry.path, depth + 1, found);
            }
            continue;
        }
        let Some(stat) = ctx.fs.stat_link(&entry.path) else {
            continue;
        };
        if stat.is_file {
            let shown = entry.path.display().to_string();
            // Bigger ones are lists that packages bring along.
            let small = stat.size < 256 << 10;
            let content = small.then(|| ctx.fs.read(&entry.path)).flatten();
            let mut item = Item::new(Kind::Config, &shown, None)
                .seen(stat.written, Sure::Exact)
                .mark(content)
                .why(format!("date of {shown}"))
                .path(&entry.path);
            item.act = Act::Edited;
            found.items.push(item);
        }
    }
}

/// Written by the system all the time, or reported by another source.
fn generated(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    [
        "/etc/ld.so.cache",
        "/etc/mtab",
        "/etc/resolv.conf",
        "/etc/adjtime",
        "/etc/machine-id",
        "/etc/fake-hwclock.data",
        "/etc/.updated",
        "/etc/.pwd.lock",
        "/etc/alternatives",
        "/etc/ssl/certs",
        "/etc/pki/ca-trust/extracted",
        "/etc/ca-certificates/extracted",
        "/etc/cups",
        "/etc/apparmor.d/cache",
        "/etc/NetworkManager/system-connections",
        "/etc/systemd",
        "/etc/cron.d",
        "/etc/cron.hourly",
        "/etc/cron.daily",
        "/etc/cron.weekly",
        "/etc/init.d",
        "/etc/xdg/autostart",
        "/etc/lvm",
        "/etc/cni",
        "/etc/udev/hwdb.bin",
        "/etc/apk/world",
        "/etc/hostname",
    ]
    .iter()
    .any(|p| text == *p)
        || name.ends_with('-')
        || name.ends_with('~')
        || name.ends_with(".lock")
        || name.ends_with(".swp")
        || name.starts_with(".#")
        || (name.starts_with("rc") && name.ends_with(".d"))
}

pub fn kernel(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    if let Some(version) = ctx.fs.text("/proc/sys/kernel/osrelease") {
        found.items.push(
            Item::new(
                Kind::Kernel,
                "running kernel",
                Some(version.trim().to_string()),
            )
            .why("/proc/sys/kernel/osrelease"),
        );
    }
    if let Some(stat) = ctx
        .fs
        .stat("/run/reboot-required")
        .filter(|s| ctx.in_window(s.written))
    {
        found.events.push(
            Event::new(
                "boot",
                Kind::Boot,
                Act::Happened,
                "restart needed",
                stat.written,
            )
            .note("an update asks for it")
            .why("/run/reboot-required"),
        );
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names() {
        let cut = |p: &str| nevra(p).map(|(n, v, a)| format!("{n} | {v} | {a}"));
        assert_eq!(
            cut("x265-libs-3.5-2.fc40.x86_64").as_deref(),
            Some("x265-libs | 3.5-2.fc40 | x86_64")
        );
        assert_eq!(
            cut("tree-0:2.3.1-2.fc45.x86_64").as_deref(),
            Some("tree | 2.3.1-2.fc45 | x86_64")
        );
        assert_eq!(cut("nonsense"), None);
    }

    #[test]
    fn fedoras_new_log() {
        let mut ctx = Ctx::from_env();
        ctx.now = i64::MAX;
        let text = "2026-12-31T13:38:30+0000 [329] INFO RPM callback transaction stop, total 1\n\
            2026-12-31T13:38:30+0000 [329] INFO RPM callback uninstall start \"tree-0:2.3.1-2.fc45.x86_64\" total 9\n\
            2026-12-31T13:38:30+0000 [329] INFO RPM callback uninstall stop \"tree-0:2.3.1-2.fc45.x86_64\" amount 9 total 9\n\
            2026-12-31T13:38:3";
        let found = dnf5_log(&ctx, text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, 1_798_724_310);
        assert_eq!(found[0].1, "tree");
    }
}

//! Windows: the registry, the event log, driver setup, scoop, chocolatey.

use std::path::PathBuf;

use jiff::civil::DateTime;

use crate::ctx::Ctx;
use crate::model::{package_kind, Act, Event, Found, Item, Kind, Sure};
use crate::win::{self, Hive, Record};

/// Version and build of Windows itself.
pub fn system(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let get = |name: &str| win::text(Hive::Machine, key, name).unwrap_or_default();
    let build = get("CurrentBuild");
    if !build.is_empty() {
        let patch = win::number(Hive::Machine, key, "UBR").unwrap_or(0);
        let mut item = Item::new(
            Kind::Os,
            "Windows",
            Some(format!("{} ({build}.{patch})", get("DisplayVersion"))),
        )
        .why(format!(r"HKLM\{key}"));
        // Set by a feature update, not by the monthly ones.
        if let Some(at) = win::number(Hive::Machine, key, "InstallDate") {
            item.at = Some((i64::from(at), Sure::Exact));
        }
        found.items.push(item);
    }
    for (name, hive, key) in [
        ("user PATH", Hive::User, "Environment"),
        (
            "system PATH",
            Hive::Machine,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        ),
    ] {
        if let Some(value) = win::text(hive, key, "Path") {
            // `%USERPROFILE%\bin` and `C:\Users\me\bin` are the same folder, and
            // installers rewrite one as the other.
            let dirs: Vec<String> = value
                .split(';')
                .filter(|d| !d.trim().is_empty())
                .map(|d| ctx.short(expand(ctx, d.trim()).trim_end_matches('\\')))
                .collect();
            found.facts.insert(name.into(), dirs.join("\n"));
        }
        if let Some(at) = win::written(hive, key).filter(|at| ctx.in_window(*at)) {
            let what = name.replace("PATH", "environment variables");
            let mut event = Event::new("registry", Kind::Path, Act::Edited, what, at)
                .note("PATH or another variable")
                .why(format!(r"last write of {}\{key}", hive.name()));
            event.id = name.into();
            found.events.push(event);
        }
    }
    found
}

/// `%NAME%` replaced by its value; unknown names stay.
fn expand(ctx: &Ctx, text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        match after.split_once('%') {
            Some((name, tail)) if ctx.var(name).is_some() => {
                out.push_str(ctx.var(name).unwrap_or_default());
                rest = tail;
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out + rest
}

/// What "Installed apps" shows.
pub fn programs(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let normal = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    let small = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    for (hive, base) in [
        (Hive::Machine, normal),
        (Hive::Machine, small),
        (Hive::User, normal),
    ] {
        for (sub, written) in win::subkeys(hive, base) {
            let key = format!(r"{base}\{sub}");
            let get = |name: &str| win::text(hive, &key, name).filter(|v| !v.trim().is_empty());
            let Some(name) = get("DisplayName") else {
                continue;
            };
            // Parts of something else, and updates (reported by `updates`).
            if win::number(hive, &key, "SystemComponent") == Some(1)
                || get("ParentKeyName").is_some()
            {
                continue;
            }
            let version = get("DisplayVersion");
            let name = without_version(&name, version.as_deref());
            let mut item = Item::new(program_kind(&name), &name, version)
                .why(format!(r"{}\{key}", hive.name()));
            item.id = format!(r"{}\{sub}", hive.name());
            item.at = Some(program_time(ctx, get("InstallDate").as_deref(), written));
            if let Some(dir) = get("InstallLocation") {
                let dir = PathBuf::from(dir.trim_matches('"'));
                // Some write "C:\" here; that would own everything.
                if dir.components().count() > 2 {
                    item.paths.push(dir);
                }
            }
            found.items.push(item);
        }
    }
    found
}

/// "Python 3.13.1 (64-bit)" with version 3.13.1150.0 stays; "7-Zip 24.08 (x64)"
/// with version 24.08 loses it.
fn without_version(name: &str, version: Option<&str>) -> String {
    match version {
        Some(v) if v.len() > 2 && name.contains(v) => {
            let short = name.replacen(v, "", 1);
            let short = short.split_whitespace().collect::<Vec<_>>().join(" ");
            let short = short.trim_end_matches([' ', '-', 'v']).to_string();
            if short.len() >= 2 {
                short
            } else {
                name.to_string()
            }
        }
        _ => name.to_string(),
    }
}

fn program_kind(name: &str) -> Kind {
    let lower = name.to_lowercase();
    let first = lower.split([' ', '-']).next().unwrap_or("");
    if lower.contains("driver") || lower.starts_with("nvidia graphics") {
        Kind::Driver
    } else if lower.starts_with("node.js")
        || lower.starts_with("microsoft visual c++")
        || lower.starts_with("microsoft .net")
        || lower.starts_with("docker desktop")
        || lower.contains("jdk")
        || package_kind(first) == Kind::Runtime
    {
        Kind::Runtime
    } else {
        Kind::App
    }
}

/// `InstallDate` only has the day. The key's last write has the second, but
/// some programs touch their key every day; it is only believed when both agree.
fn program_time(ctx: &Ctx, day: Option<&str>, written: i64) -> (i64, Sure) {
    let Some(day) = day.and_then(|d| day_start(ctx, d)) else {
        return (written, Sure::File);
    };
    if (day - 3600..day + 90_000).contains(&written) {
        (written, Sure::Exact)
    } else {
        (day, Sure::Day)
    }
}

/// `20261224`
fn day_start(ctx: &Ctx, day: &str) -> Option<i64> {
    let day = day.trim();
    if day.len() != 8 || !day.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let date = jiff::civil::Date::new(
        day[..4].parse().ok()?,
        day[4..6].parse().ok()?,
        day[6..].parse().ok()?,
    )
    .ok()?;
    let zoned = ctx.tz.to_zoned_datetime(date.at(0, 0, 0, 0)).ok()?;
    Some(zoned.timestamp().as_second())
}

/// Run keys, the Startup folders, new services.
pub fn startup(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let run = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    for (hive, key, who) in [
        (Hive::User, run.to_string(), "at sign-in"),
        (Hive::Machine, run.to_string(), "at sign-in, everyone"),
        (Hive::User, format!("{run}Once"), "once at sign-in"),
        (
            Hive::Machine,
            format!("{run}Once"),
            "once at sign-in, everyone",
        ),
        (
            Hive::Machine,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run".into(),
            "at sign-in, everyone",
        ),
    ] {
        let names = win::value_names(hive, &key);
        for name in &names {
            let mut item =
                Item::new(Kind::Startup, name, None).why(format!(r"{}\{key}", hive.name()));
            item.id = format!(r"{}\{key}\{name}", hive.name());
            item.notes.push(format!("starts {who}"));
            found.items.push(item);
        }
        // The key has one date for all its values: which one is new can only
        // be said by comparing with an earlier run.
        if let Some(at) = win::written(hive, &key).filter(|at| ctx.in_window(*at)) {
            // Windows empties RunOnce at every sign-in. What left the other
            // lists is known by comparing.
            if names.is_empty() {
                continue;
            }
            let mut event = Event::new("startup", Kind::Startup, Act::Edited, "startup list", at)
                .why(format!(r"last write of {}\{key}", hive.name()));
            event.id = format!(r"{}\{key}", hive.name());
            event.notes.push(format!("{who}, has {}", names.join(", ")));
            found.events.push(event);
        }
    }
    for dir in [
        ctx.app_support()
            .join(r"Microsoft\Windows\Start Menu\Programs\Startup"),
        PathBuf::from(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Startup"),
    ] {
        for file in ctx.fs.list(&dir) {
            if file.name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let Some(stat) = ctx.fs.stat(&file.path) else {
                continue;
            };
            let mut item = Item::new(Kind::Startup, file.name.trim_end_matches(".lnk"), None)
                .seen(stat.arrived, Sure::File)
                .mark(ctx.fs.read(&file.path))
                .why(format!("date of {}", ctx.short(&file.path)))
                .path(&file.path);
            item.id = file.path.display().to_string();
            item.notes.push("in the Startup folder".into());
            found.items.push(item);
        }
    }
    let query = "*[System[Provider[@Name='Service Control Manager'] and (EventID=7045)";
    for record in win::events("System", query, ctx.start) {
        let Some(name) = record.data.first() else {
            continue;
        };
        let driver = record.data.get(2).is_some_and(|t| t.contains("driver"));
        let kind = if driver { Kind::Driver } else { Kind::Startup };
        found.events.push(
            Event::new("startup", kind, Act::Installed, name.as_str(), record.at)
                .note(if driver { "driver service" } else { "service" })
                .why("System event log, event 7045"),
        );
    }
    found
}

/// Windows Update and MSI packages, from the event log.
pub fn updates(ctx: &Ctx) -> Found {
    let mut found = Found::default();
    let query = "*[System[Provider[@Name='Microsoft-Windows-WindowsUpdateClient'] and (EventID=19)";
    for record in win::events("System", query, ctx.start) {
        found.events.extend(windows_update(&record));
    }
    let query = "*[System[Provider[@Name='Microsoft-Windows-Servicing'] and (EventID=2)";
    for record in win::events("Setup", query, ctx.start) {
        // Package id, reason, new state, ...
        let Some(id) = record.data.iter().find(|d| d.starts_with("KB")) else {
            continue;
        };
        if found.events.iter().any(|e| e.name.contains(id.as_str())) {
            continue;
        }
        found.events.push(
            Event::new("updates", Kind::Os, Act::Installed, id.as_str(), record.at)
                .note("Windows update")
                .why("Setup event log, event 2"),
        );
    }
    let query = "*[System[Provider[@Name='MsiInstaller'] and (EventID=1033 or EventID=1034)";
    for record in win::events("Application", query, ctx.start) {
        found.events.extend(msi(&record));
    }
    found
}

fn windows_update(record: &Record) -> Option<Event> {
    let title = record.data.first()?.trim();
    let lower = title.to_lowercase();
    let (kind, note) = if lower.contains("defender") || lower.contains("security intelligence") {
        (Kind::Data, "security data, automatic")
    } else if lower.contains("driver")
        || [
            " - display - ",
            " - net - ",
            " - system - ",
            " - media - ",
            " - firmware - ",
        ]
        .iter()
        .any(|w| lower.contains(w))
    {
        (Kind::Driver, "driver from Windows Update")
    } else if lower.contains("(kb") || lower.contains("windows 1") {
        (Kind::Os, "Windows update")
    } else {
        (Kind::App, "from the Store")
    };
    // "... KB2267602 (Version 1.469.53.0) - Current Channel (Broad)", daily.
    if kind == Kind::Data {
        let version = title
            .split_once("(Version ")
            .and_then(|(_, v)| v.split(')').next());
        return Some(
            Event::new(
                "updates",
                kind,
                Act::Arrived,
                "Defender definitions",
                record.at,
            )
            .versions(None, version.map(str::to_string))
            .note(note)
            .why("System event log, WindowsUpdateClient event 19"),
        );
    }
    // "9NBLGGH4NNS1-Microsoft.DesktopAppInstaller"
    let name = match title.split_once('-') {
        Some((id, rest)) if id.len() == 12 && !id.contains(' ') => rest,
        _ => title,
    };
    Some(
        Event::new("updates", kind, Act::Installed, name, record.at)
            .note(note)
            .why("System event log, WindowsUpdateClient event 19"),
    )
}

/// 1033 installed, 1034 removed: name, version, language, status, maker.
fn msi(record: &Record) -> Option<Event> {
    let name = record.data.first()?.trim();
    let version = record.data.get(1).map(|v| v.trim().to_string());
    // Status 0 is success, 3010 success with a restart to come.
    let status = record.data.get(3).map_or("0", |s| s.trim());
    if name.is_empty() || !matches!(status, "0" | "3010" | "1641") {
        return None;
    }
    let act = if record.id == 1034 {
        Act::Removed
    } else {
        Act::Installed
    };
    let shown = without_version(name, version.as_deref());
    let mut event = Event::new("programs", program_kind(name), act, shown, record.at).why(format!(
        "Application event log, MsiInstaller event {}",
        record.id
    ));
    if act == Act::Removed {
        event.from = version;
    } else {
        event.to = version;
    }
    Some(event)
}

/// Driver packages, from the log Windows keeps of every device install.
pub fn drivers(ctx: &Ctx) -> Found {
    let mut found = Found::default();
    let log = r"C:\Windows\INF\setupapi.dev.log";
    if let Some(text) = ctx.fs.tail(log, 8 << 20) {
        for (at, name) in imported(ctx, &text) {
            found.events.push(
                Event::new("drivers", Kind::Driver, Act::Installed, name, at)
                    .note("driver package")
                    .why(log),
            );
        }
    }
    found
}

/// ```text
/// >>>  [Setup Import Driver Package - C:\...\nv_dispi.inf]
/// >>>  Section start 2026/12/24 14:00:05.123
///      ...
/// <<<  Section end 2026/12/24 14:00:09.456
/// <<<  [Exit status: SUCCESS]
/// ```
fn imported(ctx: &Ctx, text: &str) -> Vec<(i64, String)> {
    let mut found: Vec<(i64, String)> = Vec::new();
    let mut open: Option<(Option<i64>, String)> = None;
    for line in text.lines() {
        if let Some(head) = line.strip_prefix(">>>  [") {
            let inf = head
                .trim_end_matches(']')
                .strip_prefix("Setup Import Driver Package - ")
                .map(|p| p.rsplit('\\').next().unwrap_or(p).to_string());
            open = inf.map(|i| (None, i));
        } else if let Some(stamp) = line.strip_prefix(">>>  Section start ") {
            if let Some((at, _)) = &mut open {
                *at = setup_time(ctx, stamp);
            }
        } else if let Some(exit) = line.strip_prefix("<<<  [Exit status: ") {
            if let Some((Some(at), name)) = open.take() {
                if exit.starts_with("SUCCESS")
                    && ctx.in_window(at)
                    && !found.iter().any(|(_, n)| *n == name)
                {
                    found.push((at, name));
                }
            }
        }
    }
    found
}

/// `2026/12/24 14:00:05.123`
fn setup_time(ctx: &Ctx, stamp: &str) -> Option<i64> {
    let stamp = stamp.trim().replace('/', "-").replace(' ', "T");
    let stamp: DateTime = stamp.parse().ok()?;
    Some(
        ctx.tz
            .to_zoned_datetime(stamp)
            .ok()?
            .timestamp()
            .as_second(),
    )
}

pub fn scoop(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    // Moved by a variable or by scoop's own config.
    let config = ctx.fs.text(ctx.config_dir().join("scoop/config.json"));
    let config: serde_json::Value = config
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default();
    let place = |var: &str, key: &str, normal: PathBuf| {
        ctx.var_dir(var)
            .or_else(|| config[key].as_str().map(PathBuf::from))
            .unwrap_or(normal)
    };
    let root = place("SCOOP", "root_path", ctx.home("scoop"));
    let global = PathBuf::from(r"C:\ProgramData\scoop");
    for root in [root, place("SCOOP_GLOBAL", "global_path", global)] {
        for app in ctx.fs.dirs(root.join("apps")) {
            let mut versions: Vec<(i64, String)> = ctx
                .fs
                .list(&app.path)
                .into_iter()
                .filter(|v| v.is_dir && !v.is_link && v.name != "current")
                .filter_map(|v| {
                    // Renamed in 2026.
                    let stat = ["scoop-install.json", "install.json"]
                        .iter()
                        .find_map(|f| ctx.fs.stat(v.path.join(f)))?;
                    Some((stat.arrived, v.name))
                })
                .collect();
            versions.sort();
            let Some((at, version)) = versions.pop() else {
                continue;
            };
            let mut item = Item::new(package_kind(&app.name), &app.name, Some(version))
                .seen(at, Sure::File)
                .path(&app.path)
                .why(format!("date of {}", ctx.short(&app.path)));
            // Old versions stay until `scoop cleanup`.
            item.from = versions.pop().map(|(_, v)| v);
            found.items.push(item);
        }
    }
    found
}

pub fn chocolatey(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let root = ctx
        .var_dir("ChocolateyInstall")
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData\chocolatey"));
    for package in ctx.fs.dirs(root.join("lib")) {
        let Some(spec) = ctx
            .fs
            .list(&package.path)
            .into_iter()
            .find(|f| f.name.ends_with(".nuspec"))
        else {
            continue;
        };
        let Some(stat) = ctx.fs.stat(&spec.path) else {
            continue;
        };
        let version = ctx.fs.text(&spec.path).and_then(|t| {
            let start = t.find("<version>")? + 9;
            Some(t[start..].split('<').next()?.trim().to_string())
        });
        found.items.push(
            Item::new(package_kind(&package.name), &package.name, version)
                .seen(stat.arrived, Sure::File)
                .path(&package.path)
                .why(format!("date of {}", ctx.short(&spec.path))),
        );
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_leave_the_name() {
        let cut = |n: &str, v: &str| without_version(n, Some(v));
        assert_eq!(cut("7-Zip 24.08 (x64)", "24.08"), "7-Zip (x64)");
        assert_eq!(cut("Git version 2.47.1", "2.47.1"), "Git version");
        assert_eq!(
            cut("Python 3.13.1 (64-bit)", "3.13.1150.0"),
            "Python 3.13.1 (64-bit)"
        );
        assert_eq!(without_version("Paint", None), "Paint");
    }

    #[test]
    fn variables_in_path() {
        let mut ctx = Ctx::from_env();
        ctx.env.insert("SINCE_TEST".into(), r"C:\me".into());
        assert_eq!(expand(&ctx, r"%SINCE_TEST%\bin"), r"C:\me\bin");
        assert_eq!(expand(&ctx, r"C:\50%\%NOT_SET%"), r"C:\50%\%NOT_SET%");
    }

    #[test]
    fn update_titles() {
        let kind = |t: &str| {
            windows_update(&Record {
                at: 1,
                id: 19,
                data: vec![t.into()],
            })
            .map(|e| (e.kind, e.name))
            .unwrap()
        };
        assert_eq!(
            kind("2026-12 Cumulative Update for Windows 11 Version 25H2 for x64-based Systems (KB5071234)").0,
            Kind::Os
        );
        assert_eq!(kind("Security Intelligence Update for Microsoft Defender Antivirus - KB2267602 (Version 1.1)").0, Kind::Data);
        assert_eq!(kind("NVIDIA - Display - 32.0.15.6603").0, Kind::Driver);
        assert_eq!(
            kind("9NBLGGH4NNS1-Microsoft.DesktopAppInstaller"),
            (Kind::App, "Microsoft.DesktopAppInstaller".to_string())
        );
    }
}

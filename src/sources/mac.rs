//! macOS: the installer's own history, launch agents, MacPorts.

use std::collections::HashMap;

use plist::Value;

use super::apps::dict;
use crate::ctx::Ctx;
use crate::model::{package_kind, Act, Event, Found, Item, Kind, Sure};

/// `/Library/Receipts/InstallHistory.plist`: OS updates, command line tools,
/// `.pkg` installers and App Store apps, each with a date.
pub fn install_history(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let path = "/Library/Receipts/InstallHistory.plist";
    let list = ctx
        .fs
        .read(path)
        .and_then(|b| Value::from_reader(std::io::Cursor::new(b)).ok())
        .and_then(Value::into_array);
    let mut before: HashMap<String, String> = HashMap::new();
    let mut entries: Vec<(i64, plist::Dictionary)> = list
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| {
            let entry = e.into_dictionary()?;
            let date = std::time::SystemTime::from(entry.get("date")?.as_date()?);
            let at = match date.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => i64::try_from(d.as_secs()).ok()?,
                Err(_) => return None,
            };
            Some((at, entry))
        })
        .collect();
    entries.sort_by_key(|(at, _)| *at);
    found.complete = entries.first().is_some_and(|(at, _)| *at < ctx.start);
    for (at, entry) in entries {
        let text = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_string)
                .unwrap_or("")
                .trim()
        };
        let version = text("displayVersion").to_string();
        let mut name = text("displayName").to_string();
        let ids: Vec<&str> = entry
            .get("packageIdentifiers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_string)
            .collect();
        if name.is_empty() {
            // Some installers leave the name out; the package id says enough.
            name = ids.first().map_or("unnamed installer", |id| id).to_string();
        }
        let is_os = name.starts_with("macOS ") || name.starts_with("Background Security");
        let background = text("contentType") == "config-data";
        let kind = if is_os {
            Kind::Os
        } else if background {
            Kind::Data
        } else if name.contains("Command Line Tools") || name == "Xcode" {
            Kind::Runtime
        } else if text("processName") == "installer" || text("processName") == "Installer" {
            Kind::App
        } else {
            package_kind(&name)
        };
        // "macOS 26.6.2" and "Command Line Tools for Xcode 26.6" carry the
        // version in the name.
        if !version.is_empty() {
            name = name
                .trim_end_matches(version.as_str())
                .trim_end()
                .to_string();
        }
        if is_os && !version.contains('.') {
            name = "macOS".into();
        }
        let key = name.clone();
        let from = before.insert(key, version.clone());
        if !ctx.in_window(at) {
            continue;
        }
        let act = match &from {
            Some(f) if *f == version => Act::Reinstalled,
            Some(_) => Act::Updated,
            None => Act::Arrived,
        };
        let from = from.filter(|f| *f != version);
        let mut event = Event::new("macos", kind, act, name, at)
            .versions(from, Some(version))
            .why(format!("{path}, written by {}", text("processName")));
        event.id = ids.first().unwrap_or(&"").to_string();
        if event.name.contains("Command Line Tools") {
            event
                .paths
                .push("/Library/Developer/CommandLineTools".into());
        }
        if background {
            event.notes.push("security data, automatic".into());
        }
        found.events.push(event);
    }
    // The system itself, for the snapshot.
    if let Some(info) = ctx
        .fs
        .read("/System/Library/CoreServices/SystemVersion.plist")
        .and_then(|b| dict(&b))
    {
        let get = |k: &str| {
            info.get(k)
                .and_then(Value::as_string)
                .unwrap_or("")
                .to_string()
        };
        let version = get("ProductVersion");
        found
            .items
            .push(Item::new(Kind::Os, "macOS", Some(version)).why("SystemVersion.plist"));
    }
    found
}

/// Launch agents and daemons: things that start by themselves.
pub fn startup(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    for (dir, what) in [
        (ctx.home("Library/LaunchAgents"), "starts at login"),
        ("/Library/LaunchAgents".into(), "starts at login"),
        ("/Library/LaunchDaemons".into(), "starts with the Mac"),
    ] {
        for file in ctx.fs.list(&dir) {
            let Some(label) = file.name.strip_suffix(".plist") else {
                continue;
            };
            let Some(stat) = ctx.fs.stat_link(&file.path) else {
                continue;
            };
            let content = ctx.fs.read(&file.path);
            let program = content.as_deref().and_then(dict).and_then(|d| {
                d.get("Program")
                    .and_then(Value::as_string)
                    .or_else(|| d.get("ProgramArguments")?.as_array()?.first()?.as_string())
                    .map(str::to_string)
            });
            let mut item = Item::new(Kind::Startup, label, None)
                .seen(stat.arrived, Sure::File)
                .mark(content)
                .path(&file.path)
                .why(ctx.short(&file.path));
            item.id = file.path.display().to_string();
            item.notes.push(what.into());
            if let Some(program) = program {
                item.notes.push(format!("runs {}", ctx.short(program)));
            }
            found.items.push(item);
        }
    }
    found
}

/// MacPorts keeps one folder per installed port and version.
pub fn macports(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let base = "/opt/local/var/macports/software";
    for port in ctx.fs.dirs(base) {
        // name-1.2.3_0.darwin_25.arm64.tbz2
        let archives = ctx.fs.list(&port.path);
        let newest = archives
            .iter()
            .filter_map(|a| Some((ctx.fs.stat(&a.path)?.arrived, &a.name)))
            .max();
        let Some((at, archive)) = newest else {
            continue;
        };
        let version = archive
            .strip_prefix(&format!("{}-", port.name))
            .and_then(|r| r.split(".darwin").next())
            .map(str::to_string);
        found.items.push(
            Item::new(package_kind(&port.name), &port.name, version)
                .seen(at, Sure::File)
                .path(&port.path)
                .why(format!("date of {}", ctx.short(&port.path))),
        );
    }
    found
}

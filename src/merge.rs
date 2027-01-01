//! Turns what the sources found into one list of changes: compares with the
//! snapshots, joins reports of the same thing, drops what isn't a change.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::ctx::{Ctx, Os};
use crate::model::{newer, package_kind, Act, Event, Found, Item, Kind, Sure, Watched};
use crate::snapshot::{hash, Remembered, Snapshot, Thing};
use crate::sources::history::{self, Ran};
use crate::sources::path::place;
use crate::sources::Report;

/// What the output needs.
#[derive(Default)]
pub struct Changes {
    pub events: Vec<Event>,
    pub ran: Vec<Ran>,
    pub notes: Vec<String>,
    /// There was a snapshot from before the window to compare with.
    pub compared: bool,
}

/// The state to remember after this run.
pub fn remember(ctx: &Ctx, reports: &[Report], salt: &[u8]) -> Snapshot {
    let mut snap = Snapshot {
        first: ctx.now,
        last: ctx.now,
        ..Snapshot::default()
    };
    for report in reports.iter().filter(|r| r.found.keep) {
        let list = snap.items.entry(report.name.into()).or_default();
        for item in &report.found.items {
            list.insert(
                item.id.clone(),
                Thing {
                    name: item.name.clone(),
                    version: item.version.clone(),
                    kind: item.kind.word().into(),
                    mark: item.mark.as_ref().map(|m| hash(salt, m)),
                },
            );
        }
        snap.facts.extend(report.found.facts.clone());
        for file in &report.found.files {
            snap.files.insert(
                file.path.display().to_string(),
                Remembered {
                    hash: hash(salt, &file.bytes),
                    kind: file.kind.word().into(),
                    text: file.show.clone(),
                },
            );
        }
    }
    snap
}

pub fn merge(ctx: &Ctx, reports: Vec<Report>, past: &[Snapshot], now: &Snapshot) -> Changes {
    let mut changes = Changes {
        compared: past.first().is_some_and(|s| s.first <= ctx.start),
        ..Changes::default()
    };
    let mut events = Vec::new();
    for Report { name, found, .. } in reports {
        let Found {
            keep,
            items,
            events: seen,
            files,
            ran,
            notes,
            complete,
            ..
        } = found;
        changes.ran.extend(ran);
        changes.notes.extend(notes);
        let mut own: Vec<Event> = net(seen);
        let known: &[Snapshot] = if complete { &[] } else { past };
        items_to_events(ctx, name, keep, items, known, now, &mut own);
        for file in files {
            own.extend(file_event(ctx, file, past, now));
        }
        events.extend(own);
    }
    events.extend(gone_files(ctx, past, now));
    events.extend(facts(ctx, past, now));
    if ctx.os == Os::Windows {
        path_writes(&mut events);
    }
    let mut events = join_moves(events);
    join_reports(ctx, &mut events);
    shadows(ctx, &mut events, past);
    changes.ran.extend(history::ran(ctx));
    changes.ran.sort_by_key(|r| r.at);
    changes
        .ran
        .dedup_by(|a, b| a.line == b.line && (a.at - b.at).abs() < 5);
    for event in &mut events {
        if event.at > ctx.now + 300 {
            event
                .notes
                .push("dated in the future, was the clock changed?".into());
        }
    }
    events.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.name.cmp(&b.name)));
    changes.events = events;
    changes
}

/// The registry says when the variables were last written, the snapshots what
/// changed in PATH: one line. Nothing written in the window means PATH changed
/// before it, however long ago the last run was.
fn path_writes(events: &mut Vec<Event>) {
    let written: HashMap<String, i64> = events
        .iter()
        .filter(|e| e.src == "registry")
        .map(|e| (e.id.clone(), e.at))
        .collect();
    let mut told = HashSet::new();
    events.retain_mut(|event| {
        if event.src != "path" || !matches!(event.id.as_str(), "user PATH" | "system PATH") {
            return true;
        }
        let Some(at) = written.get(&event.id) else {
            return false;
        };
        event.at = *at;
        told.insert(event.id.clone());
        true
    });
    events.retain(|e| e.src != "registry" || !told.contains(&e.id));
}

/// Several records about one thing become one: the first old version, the last
/// new one.
fn net(mut events: Vec<Event>) -> Vec<Event> {
    events.sort_by_key(|e| e.at);
    let mut out: Vec<Event> = Vec::new();
    let mut index: HashMap<(String, &'static str, String), usize> = HashMap::new();
    for event in events {
        let key = (event.id.clone(), event.src, event.name.clone());
        let Some(at) = index.get(&key).copied() else {
            index.insert(key, out.len());
            out.push(event);
            continue;
        };
        let first = &mut out[at];
        let fresh = first.act == Act::Installed;
        let from = if first.act == Act::Reinstalled {
            event.from.clone()
        } else {
            first.from.take()
        };
        let removed_first = first.act == Act::Removed;
        *first = Event {
            from,
            act: match event.act {
                Act::Removed => Act::Removed,
                _ if fresh => Act::Installed,
                _ if removed_first => Act::Updated,
                act => act,
            },
            ..event
        };
        if first.act == Act::Removed && fresh {
            first.notes.insert(0, "installed and removed again".into());
        }
        if first.from == first.to && first.from.is_some() {
            first.from = None;
            first.act = Act::Reinstalled;
        }
    }
    out
}

/// What the snapshots say about one id: its value in each, oldest first.
struct Series<'a> {
    /// (first seen, last seen, value); `None` is "was not there".
    values: Vec<(i64, i64, Option<&'a Thing>)>,
}

impl<'a> Series<'a> {
    fn of(past: &'a [Snapshot], source: &str, id: &str) -> Series<'a> {
        Series {
            values: past
                .iter()
                // A snapshot without this source says nothing about it.
                .filter_map(|s| Some((s.first, s.last, s.items.get(source)?.get(id))))
                .collect(),
        }
    }

    /// When the value became what it is now: after the first, before the second.
    fn turned(&self, now: Option<&Thing>, clock: i64) -> Option<(i64, i64)> {
        let mut until = clock;
        for (first, last, value) in self.values.iter().rev() {
            let same = match (value, now) {
                (Some(a), Some(b)) => a.same(b),
                (a, b) => a.is_none() && b.is_none(),
            };
            if !same {
                return Some((*last, until));
            }
            until = *first;
        }
        None
    }
}

fn items_to_events(
    ctx: &Ctx,
    source: &'static str,
    keep: bool,
    items: Vec<Item>,
    past: &[Snapshot],
    now: &Snapshot,
    events: &mut Vec<Event>,
) {
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for (i, event) in events.iter().enumerate() {
        by_id.insert(event.id.clone(), i);
        // dpkg writes "x:amd64" where the status file has "x".
        by_id.entry(event.name.clone()).or_insert(i);
    }
    for item in items {
        let series = if keep {
            Series::of(past, source, &item.id)
        } else {
            Series { values: Vec::new() }
        };
        let current = now.items.get(source).and_then(|s| s.get(&item.id));
        let before = series.values.first().map(|(_, _, t)| *t);
        let turned = series.turned(current, ctx.now);

        if let Some(i) = by_id.get(&item.id).or_else(|| by_id.get(&item.name)) {
            // A log already told the story; the database only adds files.
            let event = &mut events[*i];
            if event.to.is_none() && event.act != Act::Removed {
                event.to = item.version.clone();
            }
            event.paths.extend(item.paths);
            continue;
        }
        let dated = item.at.filter(|(at, _)| ctx.in_window(*at));
        if let Some((at, sure)) = dated {
            // Seen with the same version before that date: only touched.
            let same = current.is_some_and(|now| {
                (now.version.is_some() || now.mark.is_some())
                    && series
                        .values
                        .iter()
                        .any(|(first, _, t)| *first < at && t.is_some_and(|t| t.same(now)))
            });
            if same && (sure == Sure::File || source == "etc") {
                continue;
            }
            let Some(mut event) = item.into_event(source_word(source)) else {
                continue;
            };
            if same {
                event.act = Act::Reinstalled;
                event.from = None;
            } else {
                apply_before(&mut event, before);
            }
            events.push(event);
            continue;
        }
        // Packages bring their files in /etc along with an old date.
        if source == "etc" {
            continue;
        }
        // No date of its own, or an old one.
        let Some((after, until)) = turned.filter(|(_, until)| *until > ctx.start) else {
            continue;
        };
        if item.at.is_some_and(|(at, _)| at > after) {
            continue; // changed after that run, but before the window
        }
        let mut event = Event::new(
            source_word(source),
            item.kind,
            Act::Arrived,
            &item.name,
            until,
        )
        .sure(Sure::Between(after))
        .versions(None, item.version.clone())
        .why("compared with the last run of since");
        event.id = item.id;
        event.notes = item.notes;
        event.dep = item.dep;
        event.paths = item.paths;
        apply_before(&mut event, before);
        events.push(event);
    }
    if keep && source != "etc" {
        removed(ctx, source, past, now, events);
    }
}

fn apply_before(event: &mut Event, before: Option<Option<&Thing>>) {
    match before {
        Some(None) => {
            event.act = Act::Installed;
            event.from = None;
        }
        Some(Some(thing)) if thing.version != event.to => {
            event.from.clone_from(&thing.version);
            event.act = match (&event.from, &event.to) {
                (Some(a), Some(b)) if newer(b, a).is_lt() => Act::Downgraded,
                _ => Act::Updated,
            };
        }
        // It was there, with other content.
        Some(Some(_)) if event.to.is_none() => event.act = Act::Edited,
        _ => {}
    }
}

fn removed(
    ctx: &Ctx,
    source: &'static str,
    past: &[Snapshot],
    now: &Snapshot,
    events: &mut Vec<Event>,
) {
    let Some(current) = now.items.get(source) else {
        return;
    };
    let mut ids: BTreeSet<&String> = BTreeSet::new();
    for snap in past {
        ids.extend(snap.items.get(source).into_iter().flat_map(BTreeMap::keys));
    }
    for id in ids {
        if current.contains_key(id) {
            continue;
        }
        let series = Series::of(past, source, id);
        let Some((after, until)) = series.turned(None, ctx.now) else {
            continue;
        };
        let Some(thing) = series.values.iter().find_map(|(_, _, t)| *t) else {
            continue;
        };
        if until <= ctx.start
            || events
                .iter()
                .any(|e| e.id == *id || e.name == thing.name && e.act == Act::Removed)
        {
            continue;
        }
        let kind = kind_from(&thing.kind).unwrap_or_else(|| package_kind(&thing.name));
        let mut event = Event::new(source_word(source), kind, Act::Removed, &thing.name, until)
            .sure(Sure::Between(after))
            .versions(thing.version.clone(), None)
            .why("it was there at the last run of since");
        event.id.clone_from(id);
        events.push(event);
    }
}

fn kind_from(word: &str) -> Option<Kind> {
    use Kind::*;
    [
        Os, Kernel, Shadow, Path, Runtime, Driver, Shell, Startup, Network, Agent, Project, Config,
        Command, App, Package, Extension, Data, Boot,
    ]
    .into_iter()
    .find(|k| k.word() == word)
}

/// The word shown for a source.
fn source_word(source: &'static str) -> &'static str {
    match source {
        "dpkg" => "apt",
        "tools" => "",
        "editors" => "extensions",
        "apps" | "programs" => "apps",
        other => other,
    }
}

/// An old version folder went and a new one came: that is an update.
fn join_moves(events: Vec<Event>) -> Vec<Event> {
    let mut groups: BTreeMap<(&'static str, String), Vec<usize>> = BTreeMap::new();
    for (i, event) in events.iter().enumerate() {
        groups
            .entry((event.src, event.name.clone()))
            .or_default()
            .push(i);
    }
    let mut from: HashMap<usize, Option<String>> = HashMap::new();
    let mut drop: BTreeSet<usize> = BTreeSet::new();
    for list in groups.values() {
        let [a, b] = list[..] else { continue };
        let (gone, come) = match (events[a].act, events[b].act) {
            (Act::Removed, Act::Installed | Act::Arrived) => (a, b),
            (Act::Installed | Act::Arrived, Act::Removed) => (b, a),
            _ => continue,
        };
        from.insert(come, events[gone].from.clone());
        drop.insert(gone);
    }
    events
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !drop.contains(i))
        .map(|(i, mut event)| {
            if let Some(old) = from.remove(&i) {
                event.from = old;
                event.act = Act::Updated;
            }
            event
        })
        .collect()
}

/// Two sources saw the same thing: keep the one that knows more.
fn join_reports(ctx: &Ctx, events: &mut Vec<Event>) {
    let installs: Vec<(PathBuf, &'static str)> = events
        .iter()
        .filter(|e| !matches!(e.src, "command" | "path" | "apps" | "etc"))
        .flat_map(|e| e.paths.iter().map(|p| (p.clone(), e.src)))
        .collect();
    // An app that updated itself after Homebrew installed it.
    let own_updates: Vec<Event> = events.iter().filter(|e| e.src == "apps").cloned().collect();
    for cask in events
        .iter_mut()
        .filter(|e| e.kind == Kind::App && e.src == "homebrew")
    {
        let newer = own_updates.iter().find(|app| {
            app.at > cask.at + 30
                && app.paths.iter().any(|p| cask.paths.contains(p))
                && match (&cask.to, &app.to) {
                    // "1.2" and "1.2-arm64" are the same one.
                    (Some(a), Some(b)) => !a.starts_with(b.as_str()) && !b.starts_with(a.as_str()),
                    _ => false,
                }
        });
        if let Some(app) = newer {
            cask.from = cask.to.take();
            cask.to.clone_from(&app.to);
            cask.at = app.at;
            cask.sure = app.sure;
            cask.act = Act::Updated;
            cask.why.clone_from(&app.why);
            cask.notes.push("updated itself".into());
        }
    }
    let covered = |event: &Event| {
        event
            .paths
            .iter()
            .any(|p| installs.iter().any(|(i, _)| p.starts_with(i)))
    };
    // A new Python brings these along.
    let runtimes: Vec<(PathBuf, i64)> = events
        .iter()
        .filter(|e| e.kind == Kind::Runtime && e.src != "pip")
        .flat_map(|e| e.paths.iter().map(|p| (p.clone(), e.at)))
        .collect();
    let came_along = |event: &Event| {
        matches!(event.name.as_str(), "pip" | "setuptools" | "wheel")
            && event.paths.iter().any(|p| {
                runtimes
                    .iter()
                    .any(|(r, at)| p.starts_with(r) && (event.at - at).abs() < 600)
            })
    };
    // Installer runs of the same minute explain generated files in /etc.
    let runs: Vec<i64> = events
        .iter()
        .filter(|e| matches!(e.src, "apt" | "rpm" | "pacman" | "apk"))
        .map(|e| e.at)
        .collect();
    let msi: Vec<(String, i64)> = events
        .iter()
        .filter(|e| e.src == "programs")
        .map(|e| (e.name.to_lowercase(), e.at))
        .collect();
    let app_names: Vec<(String, i64)> = events
        .iter()
        .filter(|e| e.src == "apps")
        .map(|e| (e.name.to_lowercase(), e.at))
        .collect();
    events.retain(|event| match event.src {
        "pip" => !came_along(event),
        "command" => !covered(event) && !cargo_made(ctx, event),
        "apps" => !covered(event),
        "etc" => !covered(event),
        // The event log and the uninstall list both know an MSI package.
        "programs" => {
            event.act == Act::Removed
                || !app_names
                    .iter()
                    .any(|(n, at)| *n == event.name.to_lowercase() && (at - event.at).abs() < 900)
        }
        _ => true,
    });
    for event in events.iter_mut() {
        if event.src == "programs" {
            event.src = "apps";
        } else if event.src == "apps" && event.sure == Sure::Day {
            // The event log has the second where the registry has the day.
            if let Some((_, at)) = msi
                .iter()
                .find(|(n, at)| *n == event.name.to_lowercase() && ctx.in_window(*at))
            {
                event.at = *at;
                event.sure = Sure::Exact;
            }
        } else if event.src == "etc" && runs.iter().any(|at| (event.at - at).abs() < 180) {
            event.dep = true;
            event.notes.push("while packages were installed".into());
        }
    }
}

/// Files in ~/.cargo/bin that are really rustup.
fn cargo_made(ctx: &Ctx, event: &Event) -> bool {
    event
        .paths
        .iter()
        .any(|p| p.starts_with(ctx.home(".cargo/bin")) && ctx.fs.exists(ctx.home(".rustup")))
}

/// A new program in front of an old one. When its package is in the list, the
/// remark goes there; when the package was only updated, it was in front
/// before and there is no news.
fn shadows(ctx: &Ctx, events: &mut Vec<Event>, past: &[Snapshot]) {
    let (hidden, mut rest): (Vec<Event>, Vec<Event>) = std::mem::take(events)
        .into_iter()
        .partition(|e| e.src == "path" && e.kind == Kind::Shadow && e.sure == Sure::File);
    // "node was found there, now here": the package that put it here says it in
    // one line.
    let mut moved = Vec::new();
    rest.retain(|e| {
        let is_move = e.src == "path" && e.kind == Kind::Shadow;
        if is_move {
            moved.push(e.clone());
        }
        !is_move
    });
    for mut event in moved {
        let before = event.from.take().unwrap_or_default();
        let after = event.to.take().unwrap_or_default();
        let full = |p: &str| match p.strip_prefix("~/") {
            Some(inside) => ctx.home(inside),
            None => PathBuf::from(p),
        };
        let real = ctx
            .fs
            .canonical(full(&after))
            .unwrap_or_else(|| full(&after));
        let was = place(ctx, &full(&before));
        let owner = rest.iter_mut().find(|e| {
            e.kind != Kind::Command
                && e.act != Act::Removed
                && e.paths.iter().any(|own| real.starts_with(own))
        });
        // Only when the old one is still there is the new one in front of it.
        if let Some(owner) = owner.filter(|_| ctx.fs.exists(full(&before))) {
            owner.kind = owner.kind.min(Kind::Shadow);
            let note = if owner.name.split('@').next() == Some(&event.name) {
                format!("now in front of {was}")
            } else {
                format!("its {} is now in front of {was}", event.name)
            };
            owner.notes.insert(0, note);
            owner.paths.push(full(&after));
            continue;
        }
        event.from = Some(was);
        event.to = Some(place(ctx, &full(&after)));
        rest.push(event);
    }
    for shadow in hidden {
        // The last run already found this one first.
        let known = shadow.paths.iter().any(|p| {
            past.iter().filter(|s| s.last < shadow.at).any(|s| {
                s.facts.iter().any(|(k, v)| {
                    k.starts_with(&format!("{} in ", shadow.name)) && *v == ctx.short(p)
                })
            })
        });
        if known {
            continue;
        }
        let owner = rest.iter_mut().find(|e| {
            e.kind != Kind::Command
                && e.act != Act::Removed
                && e.paths
                    .iter()
                    .any(|own| shadow.paths.iter().any(|p| p.starts_with(own)))
        });
        match owner {
            Some(owner)
                if matches!(owner.act, Act::Updated | Act::Downgraded | Act::Reinstalled)
                    || owner.notes.iter().any(|n| n.contains("in front of ")) => {}
            Some(owner) => {
                owner.kind = owner.kind.min(Kind::Shadow);
                let note = shadow.notes.first().cloned().unwrap_or_default();
                // Without an old version nobody knows whether this is new.
                let now = if owner.act == Act::Installed {
                    "now "
                } else {
                    ""
                };
                let command = if owner.name.split('@').next() == Some(&shadow.name) {
                    format!("{now}{note}")
                } else {
                    format!("its {} is {now}{note}", shadow.name)
                };
                owner.notes.insert(0, command);
                owner.why = format!("{}; {}", owner.why, shadow.why);
                owner.paths.extend(shadow.paths);
            }
            None => {
                rest.retain(|e| {
                    e.kind != Kind::Command || !e.paths.iter().any(|p| shadow.paths.contains(p))
                });
                rest.push(shadow);
            }
        }
    }
    *events = rest;
}

fn file_event(ctx: &Ctx, file: Watched, past: &[Snapshot], now: &Snapshot) -> Option<Event> {
    let key = file.path.display().to_string();
    let current = now.files.get(&key)?;
    // Only snapshots that looked at configs at all.
    let seen: Vec<(i64, i64, Option<&Remembered>)> = past
        .iter()
        .filter(|s| s.items.contains_key("config"))
        .map(|s| (s.first, s.last, s.files.get(&key)))
        .collect();
    let written_now = ctx.in_window(file.written);
    let before = seen.first().map(|(_, _, f)| *f);
    let mut event = Event::new("config", file.kind, Act::Edited, &file.label, file.written)
        .why(format!("date of {}", file.label))
        .path(&file.path);
    event.id = key;
    if file.kind == Kind::Shell && file.show.as_ref().is_some_and(|t| t.lines().any(sets_path)) {
        event.notes.push("sets PATH".into());
    }
    if file.secret {
        event.notes.push("lines not shown, may hold keys".into());
    }
    match before {
        // Never seen before: the date is all there is.
        None => return (written_now && file.dated).then_some(event),
        Some(Some(old)) if old.hash == current.hash => {
            // The same text again, so nothing changed since the oldest run here.
            // A write from before that run is only known by the file's date.
            let unseen = seen
                .first()
                .is_some_and(|(first, ..)| file.written < *first);
            return (unseen && written_now && file.dated).then_some(event);
        }
        Some(Some(old)) => {
            let (Some(old), Some(new)) = (&old.text, &current.text) else {
                event.at = moment(ctx, &file, &seen, current, &mut event.sure)?;
                return Some(event);
            };
            let diff = lines_changed(old, new);
            if diff.is_empty() {
                event.notes.push(if old == new {
                    "a redacted value changed".into()
                } else {
                    "lines moved".into()
                });
            } else {
                if diff.iter().any(|l| sets_path(&l[2..])) {
                    event.notes.retain(|n| n != "sets PATH");
                    event.notes.insert(0, "PATH changed".into());
                    event.kind = event.kind.min(Kind::Path);
                }
                event.notes.insert(0, count_lines(&diff));
                event.diff = diff;
            }
        }
        Some(None) => {
            event.act = Act::Installed;
            event.notes.insert(0, "new file".into());
        }
    }
    event.why = format!(
        "date of {}, compared with the last run of since",
        file.label
    );
    event.at = moment(ctx, &file, &seen, current, &mut event.sure)?;
    Some(event)
}

/// The file's own date when it fits, else the runs of `since` around it.
fn moment(
    ctx: &Ctx,
    file: &Watched,
    seen: &[(i64, i64, Option<&Remembered>)],
    current: &Remembered,
    sure: &mut Sure,
) -> Option<i64> {
    let mut until = ctx.now;
    for (first, last, value) in seen.iter().rev() {
        if value.is_some_and(|f| f.hash == current.hash) {
            until = *first;
            continue;
        }
        if file.dated && file.written >= *last && file.written <= until {
            return ctx.in_window(file.written).then_some(file.written);
        }
        *sure = Sure::Between(*last);
        return (until > ctx.start).then_some(until);
    }
    Some(file.written)
}

fn sets_path(line: &str) -> bool {
    let line = line.trim_start();
    if line.starts_with('#') {
        return false;
    }
    line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|w| w == "PATH" || w == "path" && line.contains("path=") || w == "fish_add_path")
}

/// `+ new line` and `- old line`, each side in file order. Good enough for
/// configs, where lines rarely repeat, and it can't take long.
pub fn lines_changed(old: &str, new: &str) -> Vec<String> {
    let mut count: HashMap<&str, i64> = HashMap::new();
    for line in old.lines() {
        *count.entry(line.trim_end()).or_default() += 1;
    }
    let mut added = Vec::new();
    for line in new.lines() {
        let line = line.trim_end();
        let left = count.entry(line).or_default();
        if *left > 0 {
            *left -= 1;
        } else if !line.trim().is_empty() {
            added.push(format!("+ {line}"));
        }
    }
    let mut diff = Vec::new();
    for line in old.lines() {
        let line = line.trim_end();
        let left = count.entry(line).or_default();
        if *left > 0 {
            *left -= 1;
            if !line.trim().is_empty() {
                diff.push(format!("- {line}"));
            }
        }
    }
    diff.extend(added);
    diff
}

fn count_lines(diff: &[String]) -> String {
    let added = diff.iter().filter(|l| l.starts_with('+')).count();
    let gone = diff.len() - added;
    let lines = |n: usize| if n == 1 { "line" } else { "lines" };
    match (added, gone) {
        (a, 0) => format!("{a} {} added", lines(a)),
        (0, g) => format!("{g} {} removed", lines(g)),
        (a, g) if a == g => format!("{a} {} changed", lines(a)),
        (a, g) => format!("{a} {} added, {g} removed", lines(a)),
    }
}

/// Configs that were there and are gone.
fn gone_files(ctx: &Ctx, past: &[Snapshot], now: &Snapshot) -> Vec<Event> {
    let mut events = Vec::new();
    if !now.items.contains_key("config") {
        return events;
    }
    let mut paths: BTreeSet<&String> = BTreeSet::new();
    for snap in past {
        paths.extend(snap.files.keys());
    }
    for path in paths {
        if now.files.contains_key(path) || ctx.fs.exists(Path::new(path)) {
            continue;
        }
        let mut until = ctx.now;
        for snap in past.iter().rev().filter(|s| s.items.contains_key("config")) {
            if let Some(file) = snap.files.get(path) {
                if until > ctx.start {
                    let kind = kind_from(&file.kind).unwrap_or(Kind::Config);
                    let mut event =
                        Event::new("config", kind, Act::Removed, ctx.short(path), until)
                            .sure(Sure::Between(snap.last))
                            .note("deleted")
                            .why("it was there at the last run of since")
                            .path(path);
                    event.id.clone_from(path);
                    events.push(event);
                }
                break;
            }
            until = snap.first;
        }
    }
    events
}

/// PATH, and which file a few well-known commands stand for.
fn facts(ctx: &Ctx, past: &[Snapshot], now: &Snapshot) -> Vec<Event> {
    let mut events = Vec::new();
    for (name, value) in &now.facts {
        let known: Vec<(i64, i64, &String)> = past
            .iter()
            .filter_map(|s| Some((s.first, s.last, s.facts.get(name)?)))
            .collect();
        let Some((_, _, before)) = known.first() else {
            continue;
        };
        if *before == value {
            continue;
        }
        let mut until = ctx.now;
        let mut after = None;
        for (first, last, old) in known.iter().rev() {
            if *old != value {
                after = Some(*last);
                break;
            }
            until = *first;
        }
        let Some(after) = after.filter(|_| until > ctx.start) else {
            continue;
        };
        let (what, place) = name.split_once(" in ").unwrap_or((name, ""));
        let mut event = if what.ends_with("PATH") {
            let diff = lines_changed(before, value);
            let note = match diff.len() {
                0 => "same folders, new order".into(),
                _ => {
                    let names: Vec<&str> = diff.iter().map(String::as_str).collect();
                    names.join(", ")
                }
            };
            let mut event = Event::new("path", Kind::Path, Act::Edited, what, until).note(note);
            event.diff = diff;
            event
        } else {
            Event::new("path", Kind::Shadow, Act::Edited, what, until)
                .versions(Some((*before).clone()), Some(value.clone()))
                .path(value)
        };
        if !place.is_empty() && place != "terminal" {
            event.notes.push(format!("in {place}"));
        }
        event.id.clone_from(name);
        event.sure = Sure::Between(after);
        event.why = "compared with the last run of since".into();
        events.push(event);
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_differences() {
        assert_eq!(lines_changed("a\nb\nc\n", "a\nx\nc\n"), ["- b", "+ x"]);
        assert!(lines_changed("a\nb\n", "b\na\n").is_empty());
        assert_eq!(lines_changed("a\n", "a\na\n"), ["+ a"]);
        assert_eq!(count_lines(&["+ a".into(), "+ b".into()]), "2 lines added");
    }

    #[test]
    fn path_and_the_registry() {
        let diff = |at| {
            let mut e = Event::new("path", Kind::Path, Act::Edited, "user PATH", at)
                .sure(Sure::Between(10));
            e.id = "user PATH".into();
            e
        };
        let write = |at| {
            let mut e = Event::new("registry", Kind::Path, Act::Edited, "user variables", at);
            e.id = "user PATH".into();
            e
        };
        let mut both = vec![diff(90), write(50)];
        path_writes(&mut both);
        assert_eq!(both.len(), 1);
        assert_eq!((both[0].src, both[0].at), ("path", 50));
        // Changed before the window, only noticed now.
        let mut before = vec![diff(90)];
        path_writes(&mut before);
        assert!(before.is_empty());
        let mut variable = vec![write(50)];
        path_writes(&mut variable);
        assert_eq!(variable.len(), 1);
    }

    #[test]
    fn one_story_per_package() {
        let event = |act, at, from: Option<&str>, to: Option<&str>| {
            Event::new("apt", Kind::Package, act, "x", at)
                .versions(from.map(Into::into), to.map(Into::into))
        };
        let out = net(vec![
            event(Act::Updated, 2, Some("1.1"), Some("1.2")),
            event(Act::Updated, 1, Some("1.0"), Some("1.1")),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].from.as_deref(), Some("1.0"));
        assert_eq!(out[0].to.as_deref(), Some("1.2"));
        let out = net(vec![
            event(Act::Removed, 1, Some("1.0"), None),
            event(Act::Installed, 2, None, Some("1.0")),
        ]);
        assert_eq!(out[0].act, Act::Reinstalled);
        let out = net(vec![
            event(Act::Installed, 1, None, Some("1.0")),
            event(Act::Removed, 2, Some("1.0"), None),
        ]);
        assert_eq!(out[0].act, Act::Removed);
        assert_eq!(out[0].notes, ["installed and removed again"]);
    }

    #[test]
    fn what_sets_path() {
        assert!(sets_path("export PATH=\"$HOME/bin:$PATH\""));
        assert!(sets_path("path=(~/bin $path)"));
        assert!(sets_path("fish_add_path ~/bin"));
        assert!(!sets_path("# PATH is set elsewhere"));
        assert!(!sets_path("export MANPATH=/x"));
        assert!(!sets_path("alias ll='ls'"));
    }
}

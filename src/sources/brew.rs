//! Homebrew writes a receipt with the time for everything it installs.
//! What was there before: another keg, or an older download in the cache.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use serde_json::Value;

use crate::ctx::{Ctx, Os};
use crate::model::{newer, package_kind, Act, Found, Item, Kind, Sure};

pub fn prefixes(ctx: &Ctx) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = ctx.var_dir("HOMEBREW_PREFIX").into_iter().collect();
    for p in ["/opt/homebrew", "/usr/local", "/home/linuxbrew/.linuxbrew"] {
        all.push(p.into());
    }
    all.push(ctx.home(".linuxbrew"));
    let mut seen = Vec::new();
    all.retain(|p| {
        let new = !seen.contains(p);
        seen.push(p.clone());
        new && (ctx.fs.exists(p.join("Cellar")) || ctx.fs.exists(p.join("Caskroom")))
    });
    all
}

struct Keg {
    name: String,
    version: String,
    at: i64,
    sure: Sure,
    dep: bool,
    needs: Vec<String>,
    path: PathBuf,
}

pub fn homebrew(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    if ctx.os == Os::Windows {
        return found;
    }
    let prefixes = prefixes(ctx);
    if prefixes.is_empty() {
        return found;
    }
    let cache = downloads(ctx);
    for prefix in prefixes {
        let mut formulae: BTreeMap<String, Vec<Keg>> = BTreeMap::new();
        for formula in ctx.fs.dirs(prefix.join("Cellar")) {
            for version in ctx.fs.dirs(&formula.path) {
                if let Some(keg) = keg(ctx, &formula.name, &version.name, version.path) {
                    formulae.entry(formula.name.clone()).or_default().push(keg);
                }
            }
        }
        let mut users: HashMap<&str, usize> = HashMap::new();
        for kegs in formulae.values() {
            if let Some(newest) = kegs.iter().max_by_key(|k| k.at) {
                for need in &newest.needs {
                    *users.entry(need.as_str()).or_default() += 1;
                }
            }
        }
        for (name, kegs) in &formulae {
            let linked = ctx
                .fs
                .link_target(prefix.join("opt").join(name))
                .and_then(|t| Some(t.file_name()?.to_string_lossy().into_owned()));
            let current = kegs
                .iter()
                .find(|k| Some(&k.version) == linked.as_ref())
                .or_else(|| kegs.iter().max_by_key(|k| k.at));
            let Some(current) = current else { continue };
            let older_keg = kegs
                .iter()
                .filter(|k| k.version != current.version && k.at <= current.at)
                .max_by_key(|k| k.at)
                .map(|k| (k.version.clone(), "the keg next to it"));
            let from = older_keg.or_else(|| {
                let (v, _) = cache
                    .get(name)?
                    .iter()
                    .filter(|(v, at)| *at < current.at - 1 && *v != current.version)
                    .max_by_key(|(_, at)| *at)?;
                // An old download of something newer proves nothing.
                (newer(v, &current.version).is_lt()).then(|| (v.clone(), "the download cache"))
            });
            let mut item = Item::new(package_kind(name), name, Some(current.version.clone()))
                .seen(current.at, current.sure)
                .path(&current.path)
                .path(prefix.join("opt").join(name));
            item.dep = current.dep;
            item.why = format!("{}/INSTALL_RECEIPT.json", ctx.short(&current.path));
            if let Some((from, source)) = from {
                item.why = format!("{}, old version from {source}", item.why);
                item.from = Some(from);
            }
            if let Some(n) = users.get(name.as_str()).filter(|n| **n > 1) {
                item.notes.push(format!("used by {n} packages"));
            }
            found.items.push(item);
        }
        casks(ctx, &prefix, &mut found);
    }
    found
}

fn keg(ctx: &Ctx, name: &str, version: &str, path: PathBuf) -> Option<Keg> {
    let receipt: Option<Value> = ctx
        .fs
        .read(path.join("INSTALL_RECEIPT.json"))
        .and_then(|b| serde_json::from_slice(&b).ok());
    let time = receipt.as_ref().and_then(|r| r["time"].as_i64());
    let (at, sure) = match time.filter(|t| *t > 0) {
        Some(t) => (t, Sure::Exact),
        // Empty kegs are left behind by interrupted installs.
        None => {
            if ctx.fs.list(&path).is_empty() {
                return None;
            }
            (ctx.fs.stat(&path)?.arrived, Sure::File)
        }
    };
    let receipt = receipt.unwrap_or(Value::Null);
    let needs = receipt["runtime_dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["full_name"].as_str())
        .map(|n| n.rsplit('/').next().unwrap_or(n).to_string())
        .collect();
    Some(Keg {
        name: name.into(),
        version: version.into(),
        at,
        sure,
        dep: receipt["installed_on_request"].as_bool() == Some(false),
        needs,
        path,
    })
    .filter(|k| !k.name.is_empty())
}

fn casks(ctx: &Ctx, prefix: &std::path::Path, found: &mut Found) {
    for cask in ctx.fs.dirs(prefix.join("Caskroom")) {
        let versions = ctx.fs.dirs(&cask.path);
        let receipt_path = cask.path.join(".metadata/INSTALL_RECEIPT.json");
        let receipt: Value = ctx
            .fs
            .read(&receipt_path)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        let newest = versions
            .iter()
            .filter_map(|v| Some((ctx.fs.stat_link(&v.path)?.arrived, &v.name)))
            .max();
        let version = receipt["source"]["version"]
            .as_str()
            .map(str::to_string)
            .or_else(|| newest.map(|(_, n)| n.clone()))
            // "1.2.3,build-hash": the part after the comma is for the download.
            .map(|v| v.split(',').next().unwrap_or(&v).to_string());
        let at = match receipt["time"].as_i64().filter(|t| *t > 0) {
            Some(t) => Some((t, Sure::Exact)),
            None => newest.map(|(at, _)| (at, Sure::File)),
        };
        let mut item = Item::new(package_kind(&cask.name), &cask.name, version);
        if item.kind == Kind::Package {
            item.kind = Kind::App;
        }
        item.id = format!("cask/{}", cask.name);
        item.at = at;
        item.why = ctx.short(receipt_path);
        item.paths.push(cask.path.clone());
        // The bundles it put in /Applications, so they aren't listed twice.
        for artifact in receipt["uninstall_artifacts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for app in artifact["app"].as_array().into_iter().flatten() {
                if let Some(app) = app.as_str() {
                    item.paths.push(PathBuf::from("/Applications").join(app));
                }
            }
        }
        item.act = Act::Arrived;
        found.items.push(item);
    }
}

/// `name--version` in the cache, with the time it was downloaded.
fn downloads(ctx: &Ctx) -> HashMap<String, Vec<(String, i64)>> {
    let dir = ctx
        .var_dir("HOMEBREW_CACHE")
        .unwrap_or_else(|| match ctx.os {
            Os::Mac => ctx.home("Library/Caches/Homebrew"),
            _ => ctx.home(".cache/Homebrew"),
        });
    let mut all: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    for entry in ctx.fs.list(dir) {
        let Some((name, version)) = entry.name.split_once("--") else {
            continue;
        };
        if name.ends_with("_bottle_manifest") || !entry.is_link {
            continue;
        }
        if let Some(stat) = ctx.fs.stat_link(&entry.path) {
            all.entry(name.into())
                .or_default()
                .push((version.into(), stat.written));
        }
    }
    all
}

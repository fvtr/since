//! Packages that languages install for themselves: npm, pip, gem.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ctx::{Ctx, Os};
use crate::model::{is_runtime, Found, Item, Kind, Sure};

/// Every `node_modules` that holds global packages, with who fills it.
pub fn global_node_modules(ctx: &Ctx) -> Vec<(&'static str, PathBuf)> {
    let mut dirs: Vec<(&'static str, PathBuf)> = Vec::new();
    if ctx.os == Os::Windows {
        dirs.push(("npm", ctx.app_support().join("npm/node_modules")));
        dirs.push((
            "pnpm",
            ctx.local_app_data().join("pnpm/global/5/node_modules"),
        ));
        dirs.push((
            "yarn",
            ctx.local_app_data().join("Yarn/Data/global/node_modules"),
        ));
        for dir in &ctx.path {
            if ctx.fs.exists(dir.join("node_modules")) {
                dirs.push(("npm", dir.join("node_modules")));
            }
        }
    }
    // Next to any `bin` folder in PATH: system node, Homebrew, nvm, custom prefixes.
    for dir in &ctx.path {
        if dir.file_name().is_some_and(|n| n == "bin") {
            if let Some(prefix) = dir.parent() {
                dirs.push(("npm", prefix.join("lib/node_modules")));
            }
        }
    }
    for p in ["/opt/homebrew/lib", "/usr/local/lib", "/usr/lib"] {
        dirs.push(("npm", Path::new(p).join("node_modules")));
    }
    dirs.push(("npm", ctx.home(".npm-global/lib/node_modules")));
    if let Some(prefix) = npmrc_prefix(ctx) {
        dirs.push(("npm", prefix.join("lib/node_modules")));
        dirs.push(("npm", prefix.join("node_modules")));
    }
    for version in ctx.fs.dirs(ctx.home(".nvm/versions/node")) {
        dirs.push(("npm", version.path.join("lib/node_modules")));
    }
    for base in [
        ctx.data_dir().join("fnm"),
        ctx.home(".fnm"),
        ctx.app_support().join("fnm"),
    ] {
        for version in ctx.fs.dirs(base.join("node-versions")) {
            dirs.push(("npm", version.path.join("installation/lib/node_modules")));
            dirs.push(("npm", version.path.join("installation/node_modules")));
        }
    }
    for base in [ctx.home("Library/pnpm"), ctx.data_dir().join("pnpm")] {
        for version in ctx.fs.dirs(base.join("global")) {
            dirs.push(("pnpm", version.path.join("node_modules")));
        }
    }
    dirs.push(("yarn", ctx.config_dir().join("yarn/global/node_modules")));
    dirs.push(("bun", ctx.home(".bun/install/global/node_modules")));
    let mut seen: Vec<PathBuf> = Vec::new();
    dirs.retain(|(_, dir)| match ctx.fs.canonical(dir) {
        Some(real) if !seen.contains(&real) => {
            seen.push(real);
            true
        }
        _ => false,
    });
    dirs
}

/// `prefix = ~/.npm-global` in `~/.npmrc`. Nothing else is read from it.
fn npmrc_prefix(ctx: &Ctx) -> Option<PathBuf> {
    let text = ctx.fs.text(ctx.home(".npmrc"))?;
    let value = text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "prefix").then(|| value.trim().trim_matches('"').to_string())
    })?;
    let path = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("${HOME}/"))
        .map_or_else(|| PathBuf::from(&value), |rest| ctx.home(rest));
    path.is_absolute().then_some(path)
}

pub fn npm(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    for (manager, dir) in global_node_modules(ctx) {
        // Debian puts hundreds of its own packages in /usr/share/nodejs and a
        // few here; those are apt's to report.
        for entry in ctx.fs.list(&dir) {
            if entry.name.starts_with('.') {
                continue;
            }
            if entry.name.starts_with('@') {
                for inner in ctx.fs.list(&entry.path) {
                    let name = format!("{}/{}", entry.name, inner.name);
                    package(ctx, manager, &dir, &name, inner, &mut found);
                }
            } else {
                package(ctx, manager, &dir, &entry.name.clone(), entry, &mut found);
            }
        }
    }
    found
}

fn package(
    ctx: &Ctx,
    manager: &str,
    dir: &Path,
    name: &str,
    entry: crate::ctx::Entry,
    found: &mut Found,
) {
    // npm keeps the old copy as .name-RANDOM while it works.
    if entry.name.starts_with('.') {
        return;
    }
    let manifest = entry.path.join("package.json");
    let Some(json) = ctx
        .fs
        .read(&manifest)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    else {
        return;
    };
    // `npm link`: the manifest changes with the project's own work, the link doesn't.
    let stat = if entry.is_link {
        ctx.fs.stat_link(&entry.path)
    } else {
        ctx.fs.stat(&manifest)
    };
    let Some(stat) = stat else { return };
    let kind = if is_runtime(name) {
        Kind::Runtime
    } else {
        Kind::Package
    };
    let mut item = Item::new(kind, name, json["version"].as_str().map(str::to_string))
        .seen(stat.arrived, Sure::File)
        .path(&entry.path)
        .why(format!("date of {}", ctx.short(manifest)));
    if manager != "npm" {
        item.notes.push(format!("{manager} global"));
    }
    // Several Nodes each have their own globals.
    item.id = format!("{name} in {}", dir.display());
    let owner = ctx.short(dir);
    if owner.contains(".nvm") || owner.contains("node-versions") {
        if let Some(version) = owner
            .split(['/', '\\'])
            .find(|p| p.starts_with('v') && p.contains('.'))
        {
            item.notes.push(format!("for node {}", &version[1..]));
        }
    }
    // npm that came with node is node's news.
    item.dep = matches!(name, "npm" | "corepack");
    found.items.push(item);
}

/// Every `site-packages` a user can install into, with a label.
pub fn site_packages(ctx: &Ctx) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut libs: Vec<PathBuf> = ["/opt/homebrew/lib", "/usr/local/lib", "/usr/lib"]
        .iter()
        .map(PathBuf::from)
        .collect();
    libs.push(ctx.home(".local/lib"));
    libs.push(ctx.home(".linuxbrew/lib"));
    libs.push("/home/linuxbrew/.linuxbrew/lib".into());
    for (base, inside) in [
        (ctx.home(".pyenv/versions"), "lib"),
        (ctx.data_dir().join("uv/python"), "lib"),
        (
            "/Library/Frameworks/Python.framework/Versions".into(),
            "lib",
        ),
        (ctx.home("Library/Python"), "lib"),
    ] {
        for version in ctx.fs.list(&base) {
            // `3.13` next to `3.13.2` is a link to it.
            if version.is_dir {
                libs.push(version.path.join(inside));
            }
        }
    }
    for name in ["miniconda3", "anaconda3", "miniforge3", ".conda"] {
        libs.push(ctx.home(name).join("lib"));
    }
    for lib in libs {
        // ~/Library/Python/3.9/lib/python/site-packages has no version.
        dirs.push(lib.join("python/site-packages"));
        for python in ctx.fs.dirs(&lib) {
            if python.name.starts_with("python3") {
                dirs.push(python.path.join("site-packages"));
                dirs.push(python.path.join("dist-packages"));
            }
        }
    }
    if ctx.os == Os::Windows {
        for base in [
            ctx.local_app_data().join("Programs/Python"),
            ctx.app_support().join("Python"),
            PathBuf::from(r"C:\"),
            PathBuf::from(r"C:\Program Files"),
        ] {
            for python in ctx.fs.dirs(&base) {
                if python.name.starts_with("Python3") {
                    dirs.push(python.path.join("Lib/site-packages"));
                    dirs.push(python.path.join("site-packages"));
                }
            }
        }
    }
    // Any other Python that is in PATH.
    for dir in &ctx.path {
        if ctx.os == Os::Windows {
            if ctx.fs.exists(dir.join("python.exe")) {
                dirs.push(dir.join("Lib/site-packages"));
            }
        } else if dir.file_name().is_some_and(|n| n == "bin") && ctx.fs.exists(dir.join("python3"))
        {
            if let Some(prefix) = dir.parent() {
                for python in ctx.fs.dirs(prefix.join("lib")) {
                    if python.name.starts_with("python3") {
                        dirs.push(python.path.join("site-packages"));
                    }
                }
            }
        }
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    dirs.retain(|dir| match ctx.fs.canonical(dir) {
        Some(real) if !seen.contains(&real) => {
            seen.push(real);
            true
        }
        _ => false,
    });
    dirs
}

pub fn pip(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let mut all: Vec<(PathBuf, crate::ctx::Entry)> = Vec::new();
    for dir in site_packages(ctx) {
        for info in ctx.fs.list(&dir) {
            if !info.is_link && dist_info(&info.name).is_some() {
                all.push((dir.clone(), info));
            }
        }
    }
    // A machine with a few Pythons has thousands of packages, and each is a
    // small file to read.
    let part = all.len().div_ceil(6).max(1);
    std::thread::scope(|scope| {
        let workers: Vec<_> = all
            .chunks(part)
            .map(|some| scope.spawn(move || python_packages(ctx, some)))
            .collect();
        for worker in workers {
            found.items.extend(worker.join().unwrap_or_default());
        }
    });
    found
}

fn python_packages(ctx: &Ctx, all: &[(PathBuf, crate::ctx::Entry)]) -> Vec<Item> {
    let mut items = Vec::new();
    for (dir, info) in all {
        if let Some((name, version)) = dist_info(&info.name) {
            // Distributions leave this file out or write their own name.
            let installer = ctx.fs.text(info.path.join("INSTALLER")).unwrap_or_default();
            let installer = installer.trim();
            if !matches!(installer, "pip" | "uv" | "poetry" | "pdm" | "conda") {
                continue;
            }
            let record = info.path.join("INSTALLER");
            let Some(stat) = ctx.fs.stat(&record) else {
                continue;
            };
            let kind = if name == "pip" {
                Kind::Runtime
            } else {
                Kind::Package
            };
            let mut item = Item::new(kind, name, Some(version.to_string()))
                .seen(stat.arrived, Sure::File)
                .path(&info.path)
                .path(dir.join(name))
                .path(dir.join(name.replace('-', "_")))
                .why(format!("date of {}", ctx.short(&record)));
            item.dep = ctx.in_window(stat.arrived) && !ctx.fs.exists(info.path.join("REQUESTED"));
            item.id = format!("{name} in {}", dir.display());
            if let Some(python) = python_of(dir) {
                item.notes.push(format!("for python {python}"));
            }
            items.push(item);
        }
    }
    items
}

/// `requests-2.32.3.dist-info` -> (`requests`, `2.32.3`)
pub fn dist_info(name: &str) -> Option<(&str, &str)> {
    name.strip_suffix(".dist-info")?
        .split_once('-')
        .filter(|(n, v)| !n.is_empty() && !v.is_empty())
}

fn python_of(dir: &Path) -> Option<String> {
    dir.components().rev().find_map(|c| {
        let part = c.as_os_str().to_str()?;
        if let Some(v) = part.strip_prefix("python3.") {
            return Some(format!("3.{v}"));
        }
        if let Some(v) = part.strip_prefix("Python3") {
            return Some(format!("3.{}", v.trim_end_matches("-32")));
        }
        (part.starts_with("3.") && part.len() < 6).then(|| part.to_string())
    })
}

pub fn gem(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let mut roots: Vec<PathBuf> = Vec::new();
    for base in [
        PathBuf::from("/opt/homebrew/lib/ruby/gems"),
        PathBuf::from("/usr/local/lib/ruby/gems"),
        PathBuf::from("/var/lib/gems"),
        PathBuf::from("/Library/Ruby/Gems"),
        ctx.home(".gem/ruby"),
        ctx.data_dir().join("gem/ruby"),
        ctx.home(".local/share/gem/ruby"),
    ] {
        roots.extend(ctx.fs.dirs(base).into_iter().map(|e| e.path));
    }
    for version in ctx.fs.dirs(ctx.home(".rbenv/versions")) {
        for inner in ctx.fs.dirs(version.path.join("lib/ruby/gems")) {
            roots.push(inner.path);
        }
    }
    roots.sort();
    roots.dedup();
    for root in roots {
        for spec in ctx.fs.list(root.join("specifications")) {
            let Some((name, version)) = spec
                .name
                .strip_suffix(".gemspec")
                .and_then(|n| n.rsplit_once('-'))
            else {
                continue;
            };
            let Some(stat) = ctx.fs.stat(&spec.path) else {
                continue;
            };
            let mut item = Item::new(Kind::Package, name, Some(version.to_string()))
                .seen(stat.arrived, Sure::File)
                .path(root.join("gems").join(format!("{name}-{version}")))
                .why(format!("date of {}", ctx.short(&spec.path)));
            // Gems keep old versions side by side.
            item.id = format!("{name}-{version} in {}", root.display());
            found.items.push(item);
        }
    }
    found
}

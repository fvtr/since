//! Runtimes and tools that live in a folder per version: nvm, mise, uv,
//! pipx, rustup, cargo, go.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::lang::dist_info;
use crate::ctx::{Ctx, Os};
use crate::model::{newer, Found, Item, Kind, Sure};

pub fn tools(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let home = |p: &str| ctx.home(p);
    let data = ctx.data_dir();
    let support = ctx.app_support();

    // One folder per version of one thing.
    for (tool, manager, dir) in [
        ("node", "nvm", home(".nvm/versions/node")),
        ("node", "fnm", data.join("fnm/node-versions")),
        ("node", "fnm", home(".fnm/node-versions")),
        ("node", "fnm", support.join("fnm/node-versions")),
        ("node", "volta", home(".volta/tools/image/node")),
        ("node", "n", "/usr/local/n/versions/node".into()),
        ("node", "nvm-windows", support.join("nvm")),
        ("python", "pyenv", home(".pyenv/versions")),
        ("ruby", "rbenv", home(".rbenv/versions")),
        ("ruby", "rvm", home(".rvm/rubies")),
        ("python", "uv", data.join("uv/python")),
        ("python", "uv", support.join("uv/python")),
        ("java", "sdkman", home(".sdkman/candidates/java")),
        ("java", "", "/Library/Java/JavaVirtualMachines".into()),
        ("java", "", home("Library/Java/JavaVirtualMachines")),
    ] {
        versions(ctx, tool, manager, &dir, &mut found);
    }
    // One folder per thing, then one per version.
    for (manager, dir) in [
        ("mise", data.join("mise/installs")),
        ("mise", ctx.local_app_data().join("mise/installs")),
        ("asdf", home(".asdf/installs")),
        ("proto", home(".proto/tools")),
    ] {
        for tool in ctx.fs.dirs(&dir) {
            versions(ctx, &tool.name, manager, &tool.path, &mut found);
        }
    }
    environments(ctx, &mut found);
    rustup(ctx, &mut found);
    single(ctx, &mut found);
    found
}

fn versions(ctx: &Ctx, tool: &str, manager: &'static str, dir: &Path, found: &mut Found) {
    let mut kept: Vec<Item> = Vec::new();
    for entry in ctx.fs.list(dir) {
        // `22 -> 22.4.1`, `current -> ...`, `latest -> ...`
        if entry.is_link || !entry.is_dir || entry.name.starts_with('.') {
            continue;
        }
        let version = version_in(&entry.name);
        if !version.contains(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let Some(stat) = ctx.fs.stat(&entry.path) else {
            continue;
        };
        // The folder's own date moves when something is added inside later, so
        // look at a file that is only written once.
        let once = [
            "LICENSE",
            "bin",
            "installation/LICENSE",
            "Contents/Info.plist",
            "BUILD",
            "lib",
        ]
        .iter()
        .filter_map(|f| ctx.fs.stat_link(entry.path.join(f)))
        .map(|s| s.arrived)
        .chain([stat.arrived])
        .min()
        .unwrap_or(stat.arrived);
        let mut item = Item::new(Kind::Runtime, tool, Some(version.clone()))
            .seen(once, Sure::File)
            .path(&entry.path)
            .why(format!("date of {}", ctx.short(&entry.path)));
        item.id = format!("{tool} {} in {}", entry.name, dir.display());
        if !manager.is_empty() {
            item.notes.push(format!("installed by {manager}"));
        }
        kept.push(item);
    }
    kept.sort_by(|a, b| {
        newer(
            a.version.as_deref().unwrap_or(""),
            b.version.as_deref().unwrap_or(""),
        )
    });
    found.items.extend(kept);
}

/// `v22.4.1` -> `22.4.1`, `cpython-3.13.2-macos-aarch64-none` -> `3.13.2`
fn version_in(name: &str) -> String {
    if name.starts_with("cpython-") || name.starts_with("pypy-") {
        return name.split('-').nth(1).unwrap_or(name).to_string();
    }
    name.strip_prefix('v')
        .filter(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        .or_else(|| name.strip_suffix(".jdk"))
        .unwrap_or(name)
        .to_string()
}

/// pipx and `uv tool`: one virtual environment per tool.
fn environments(ctx: &Ctx, found: &mut Found) {
    for (manager, dir) in [
        ("pipx", ctx.data_dir().join("pipx/venvs")),
        ("pipx", ctx.home(".local/pipx/venvs")),
        ("pipx", ctx.home("pipx/venvs")),
        ("pipx", ctx.home("Library/Application Support/pipx/venvs")),
        ("uv tool", ctx.data_dir().join("uv/tools")),
        ("uv tool", ctx.app_support().join("uv/tools")),
        ("uv tool", ctx.app_support().join("uv/data/tools")),
    ] {
        for tool in ctx.fs.dirs(&dir) {
            let Some((version, info)) = version_in_venv(ctx, &tool.path, &tool.name) else {
                continue;
            };
            let Some(stat) = ctx.fs.stat(info.join("METADATA")).or(ctx.fs.stat(&info)) else {
                continue;
            };
            let mut item = Item::new(Kind::Package, &tool.name, Some(version))
                .seen(stat.arrived, Sure::File)
                .path(&tool.path)
                .why(format!("date of {}", ctx.short(info)));
            item.id = format!("{} in {}", tool.name, dir.display());
            item.notes.push(manager.to_string());
            found.items.push(item);
        }
    }
}

fn version_in_venv(ctx: &Ctx, venv: &Path, name: &str) -> Option<(String, PathBuf)> {
    let mut sites = vec![venv.join("Lib/site-packages")];
    for python in ctx.fs.dirs(venv.join("lib")) {
        sites.push(python.path.join("site-packages"));
    }
    let wanted = plain(name);
    sites.iter().flat_map(|s| ctx.fs.list(s)).find_map(|e| {
        let (n, v) = dist_info(&e.name)?;
        (plain(n) == wanted).then(|| (v.to_string(), e.path.clone()))
    })
}

fn plain(name: &str) -> String {
    name.to_lowercase().replace(['_', '.'], "-")
}

fn rustup(ctx: &Ctx, found: &mut Found) {
    let root = ctx
        .var_dir("RUSTUP_HOME")
        .unwrap_or_else(|| ctx.home(".rustup"));
    for chain in ctx.fs.list(root.join("toolchains")) {
        if !chain.is_dir {
            continue;
        }
        // Rewritten by every `rustup update` that changes the toolchain.
        let hash = root.join("update-hashes").join(&chain.name);
        let Some(stat) = ctx.fs.stat(&hash).or(ctx.fs.stat(&chain.path)) else {
            continue;
        };
        let version = if ctx.in_window(stat.arrived) {
            let manifest = chain
                .path
                .join("lib/rustlib/multirust-channel-manifest.toml");
            ctx.fs.text(manifest).and_then(|t| manifest_version(&t))
        } else {
            None
        };
        let short = chain.name.split('-').next().unwrap_or(&chain.name);
        let mut item = Item::new(Kind::Runtime, format!("rust {short}"), version)
            .seen(stat.arrived, Sure::File)
            .path(&chain.path)
            .why(format!("date of {}", ctx.short(&hash)));
        item.id = chain.name.clone();
        item.notes.push("rustup".into());
        found.items.push(item);
    }
}

fn manifest_version(text: &str) -> Option<String> {
    let at = text.find("[pkg.rustc]")?;
    let line = text[at..].lines().find(|l| l.starts_with("version"))?;
    let version = line.split('"').nth(1)?;
    version.split(' ').next().map(str::to_string)
}

/// Tools that are one file and update themselves.
fn single(ctx: &Ctx, found: &mut Found) {
    for (name, path) in [
        ("bun", ".bun/bin/bun"),
        ("deno", ".deno/bin/deno"),
        ("volta", ".volta/bin/volta"),
    ] {
        let path = ctx.home(path);
        if let Some(stat) = ctx.fs.stat(&path).filter(|s| s.is_file) {
            found.items.push(
                Item::new(Kind::Runtime, name, None)
                    .seen(stat.arrived, Sure::File)
                    .path(&path)
                    .why(format!("date of {}", ctx.short(&path))),
            );
        }
    }
}

pub fn cargo(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let root = ctx
        .var_dir("CARGO_INSTALL_ROOT")
        .or_else(|| ctx.var_dir("CARGO_HOME"))
        .unwrap_or_else(|| ctx.home(".cargo"));
    let record = root.join(".crates2.json");
    let Some(json) = ctx
        .fs
        .read(&record)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    else {
        return found;
    };
    for (key, info) in json["installs"].as_object().into_iter().flatten() {
        let mut words = key.split(' ');
        let (Some(name), Some(version)) = (words.next(), words.next()) else {
            continue;
        };
        let mut item = Item::new(Kind::Package, name, Some(version.to_string()));
        for bin in info["bins"].as_array().into_iter().flatten() {
            let Some(bin) = bin.as_str() else { continue };
            let path = root.join("bin").join(bin);
            if let Some(stat) = ctx.fs.stat(&path) {
                item.at = Some((stat.arrived, Sure::File));
                item.why = format!("date of {}", ctx.short(&path));
            }
            item.paths.push(path);
        }
        found.items.push(item);
    }
    found
}

pub fn go(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let dir = ctx
        .var_dir("GOBIN")
        .or_else(|| ctx.var_dir("GOPATH").map(|p| p.join("bin")))
        .unwrap_or_else(|| ctx.home("go/bin"));
    for bin in ctx.fs.list(dir) {
        let Some(stat) = ctx.fs.stat(&bin.path).filter(|s| s.is_file) else {
            continue;
        };
        let mut item = Item::new(Kind::Package, bin.name.trim_end_matches(".exe"), None)
            .seen(stat.arrived, Sure::File)
            .path(&bin.path)
            .why(format!("date of {}", ctx.short(&bin.path)));
        if ctx.in_window(stat.arrived) {
            item.version = ctx.fs.read(&bin.path).and_then(|b| module_version(&b));
        }
        item.notes.push("go install".into());
        found.items.push(item);
    }
    // The toolchain itself, when it was unpacked by hand.
    let path = Path::new("/usr/local/go/VERSION");
    if ctx.os != Os::Windows {
        if let (Some(stat), Some(text)) = (ctx.fs.stat(path), ctx.fs.text(path)) {
            let version = text.lines().next().unwrap_or("").trim_start_matches("go");
            found.items.push(
                Item::new(Kind::Runtime, "go", Some(version.to_string()))
                    .seen(stat.arrived, Sure::File)
                    .path("/usr/local/go")
                    .why("date of /usr/local/go/VERSION"),
            );
        }
    }
    found
}

/// Go puts `mod<TAB>path<TAB>version` into every binary it builds.
fn module_version(bytes: &[u8]) -> Option<String> {
    let mark = b"\nmod\t";
    let at = bytes.windows(mark.len()).position(|w| w == mark)? + mark.len();
    let line = bytes[at..].split(|b| *b == b'\n').next()?;
    let line = std::str::from_utf8(line.get(..line.len().min(500))?).ok()?;
    let version = line.split('\t').nth(1)?.trim_start_matches('v');
    (version != "(devel)").then(|| version.to_string())
}

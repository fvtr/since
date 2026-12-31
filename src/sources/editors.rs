//! Editor extensions. VS Code and its forks keep one JSON with timestamps.

use serde_json::Value;

use crate::ctx::{Ctx, Os};
use crate::model::{Found, Item, Kind, Sure};

const EDITORS: &[(&str, &str)] = &[
    ("vs code", ".vscode"),
    ("vs code insiders", ".vscode-insiders"),
    ("vscodium", ".vscode-oss"),
    ("vs code server", ".vscode-server"),
    ("cursor", ".cursor"),
    ("windsurf", ".windsurf"),
    ("antigravity", ".antigravity"),
];

pub fn extensions(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    for (editor, dir) in EDITORS {
        let record = ctx.home(dir).join("extensions/extensions.json");
        let Some(list) = ctx
            .fs
            .read(&record)
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            continue;
        };
        for ext in list.as_array().into_iter().flatten() {
            let Some(id) = ext["identifier"]["id"].as_str() else {
                continue;
            };
            let mut item = Item::new(
                Kind::Extension,
                id,
                ext["version"].as_str().map(str::to_string),
            )
            .why(ctx.short(&record));
            item.id = format!("{editor}/{id}");
            item.notes.push((*editor).to_string());
            let folder = ext["relativeLocation"]
                .as_str()
                .map(|f| ctx.home(dir).join("extensions").join(f));
            item.at = match ext["metadata"]["installedTimestamp"].as_i64() {
                Some(ms) if ms > 0 => Some((ms / 1000, Sure::Exact)),
                _ => folder
                    .as_ref()
                    .and_then(|f| ctx.fs.stat(f.join("package.json")))
                    .map(|s| (s.arrived, Sure::File)),
            };
            item.paths.extend(folder);
            found.items.push(item);
        }
    }
    found
}

pub fn jetbrains(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let base = match ctx.os {
        Os::Linux => ctx.data_dir().join("JetBrains"),
        _ => ctx.app_support().join("JetBrains"),
    };
    for ide in ctx.fs.dirs(base) {
        let plugins = match ctx.os {
            Os::Linux => ide.path.clone(),
            _ => ide.path.join("plugins"),
        };
        for plugin in ctx.fs.dirs(plugins) {
            // The jar folder is written once per install.
            let Some(stat) = ctx.fs.stat(plugin.path.join("lib")) else {
                continue;
            };
            let mut item = Item::new(Kind::Extension, &plugin.name, None)
                .seen(stat.arrived, Sure::File)
                .path(&plugin.path)
                .why(format!("date of {}", ctx.short(&plugin.path)));
            item.id = format!("{}/{}", ide.name, plugin.name);
            item.notes.push(ide.name.clone());
            found.items.push(item);
        }
    }
    found
}

//! Application bundles on macOS.

use std::path::Path;

use plist::Value;

use crate::ctx::Ctx;
use crate::model::{Found, Item, Kind, Sure};

pub fn applications(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    for dir in [
        "/Applications".into(),
        "/Applications/Utilities".into(),
        ctx.home("Applications"),
    ] {
        let dir: std::path::PathBuf = dir;
        for app in ctx.fs.list(&dir) {
            if !app.name.ends_with(".app") || app.is_link {
                continue;
            }
            let contents = app.path.join("Contents");
            let info_path = contents.join("Info.plist");
            let Some(arrived) = arrived(ctx, &contents) else {
                continue;
            };
            let name = app.name.trim_end_matches(".app");
            let info = ctx.fs.read(&info_path).and_then(|b| dict(&b));
            let text = |key: &str| {
                info.as_ref()
                    .and_then(|d| d.get(key))
                    .and_then(Value::as_string)
                    .map(str::to_string)
            };
            let version = text("CFBundleShortVersionString").or_else(|| text("CFBundleVersion"));
            let mut item = Item::new(Kind::App, name, version)
                .seen(arrived, Sure::File)
                .path(&app.path)
                .why(format!("date of {}", ctx.short(&info_path)));
            item.id = app.path.display().to_string();
            found.items.push(item);
        }
    }
    found
}

pub fn dict(bytes: &[u8]) -> Option<plist::Dictionary> {
    Value::from_reader(std::io::Cursor::new(bytes))
        .ok()?
        .into_dictionary()
}

/// An update replaces every file of a bundle, so the oldest of a few tells
/// when that last happened. One touched file doesn't move it.
fn arrived(ctx: &Ctx, contents: &Path) -> Option<i64> {
    let mut oldest: Option<i64> = None;
    let mut look = |path: &Path| {
        if let Some(stat) = ctx.fs.stat_link(path).filter(|s| s.is_file) {
            oldest = Some(oldest.map_or(stat.arrived, |o| o.min(stat.arrived)));
        }
    };
    look(&contents.join("Info.plist"));
    look(&contents.join("PkgInfo"));
    look(&contents.join("_CodeSignature/CodeResources"));
    for program in ctx.fs.list(contents.join("MacOS")).iter().take(5) {
        look(&program.path);
    }
    oldest
}

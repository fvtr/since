//! The git repository the user is standing in: which dependencies moved in a
//! lockfile, branch switches, new `.env` files, build config, submodules.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::ctx::{run_in, Ctx, Os};
use crate::model::{Act, Event, Found, Kind};

const LIMIT: Duration = Duration::from_millis(2500);

/// The top folder of the repository around `dir`, and its git folder.
pub fn repository(ctx: &Ctx, dir: &Path) -> Option<(PathBuf, PathBuf)> {
    for top in dir.ancestors() {
        let git = top.join(".git");
        let Some(stat) = ctx.fs.stat(&git) else {
            continue;
        };
        if stat.is_dir {
            return Some((top.into(), git));
        }
        // A worktree or submodule: a file that says where the real one is.
        let text = ctx.fs.text(&git)?;
        let target = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
        let target = if target.is_absolute() {
            target
        } else {
            top.join(target)
        };
        return Some((top.into(), target));
    }
    None
}

/// Runs git without letting the repository's own config start programs or
/// reach the network.
pub fn git(top: &Path, args: &[&str]) -> Option<String> {
    let mut all = vec![
        "-c",
        "core.fsmonitor=false",
        "-c",
        "log.showSignature=false",
        "--no-pager",
    ];
    all.extend(args);
    run_in(top, "git", &all, LIMIT)
}

/// A filter (`filter.x.clean`) is a program that git starts to compare files,
/// and a repository can bring its own. Options that switch them all off, or
/// `None` when that isn't possible.
fn no_filters(ctx: &Ctx, top: &Path, git_dir: &Path) -> Option<Vec<String>> {
    let shared = ctx
        .fs
        .text(git_dir.join("commondir"))
        .map_or_else(|| git_dir.to_path_buf(), |c| git_dir.join(c.trim()));
    let has_some = [shared.join("config"), git_dir.join("config.worktree")]
        .iter()
        .filter_map(|f| ctx.fs.text(f))
        .map(|t| t.to_lowercase())
        .any(|t| t.contains("filter") || t.contains("include"));
    let mut off = Vec::new();
    if !has_some {
        return Some(off);
    }
    let names = git(
        top,
        &["config", "--includes", "--name-only", "--list", "-z"],
    )?;
    for name in names.split('\0').filter(|n| n.starts_with("filter.")) {
        // `-c` ends the name at the first `=`.
        if name.contains('=') {
            return None;
        }
        let value = if name.ends_with(".required") {
            "false"
        } else {
            ""
        };
        off.push("-c".into());
        off.push(format!("{name}={value}"));
    }
    Some(off)
}

/// On a Mac without the Command Line Tools, `/usr/bin/git` opens a dialog that
/// offers to install them.
fn only_a_stub(ctx: &Ctx) -> bool {
    ctx.os == Os::Mac
        && super::path::find(ctx, "git")
            .first()
            .is_some_and(|g| g.starts_with("/usr/bin"))
        && ![
            "/Library/Developer/CommandLineTools/usr/bin/git",
            "/var/db/xcode_select_link",
            "/Applications/Xcode.app/Contents/Developer",
        ]
        .iter()
        .any(|p| ctx.fs.exists(p))
}

struct Move {
    at: i64,
    old: String,
    new: String,
    what: String,
}

pub fn project(ctx: &Ctx) -> Found {
    let mut found = Found::default();
    if !ctx.live {
        return found;
    }
    let Some((top, git_dir)) = repository(ctx, &ctx.cwd) else {
        return found;
    };
    if only_a_stub(ctx) {
        return found;
    }
    let moves = ctx
        .fs
        .tail(git_dir.join("logs/HEAD"), 4 << 20)
        .map(|t| reflog(&t))
        .unwrap_or_default();
    // Where HEAD was when the window opened.
    let base = moves
        .iter()
        .rev()
        .find(|m| m.at < ctx.start)
        .map(|m| m.new.clone())
        .or_else(|| moves.first().map(|m| m.old.clone()));
    let inside: Vec<&Move> = moves.iter().filter(|m| ctx.in_window(m.at)).collect();
    let why = "the reflog (.git/logs/HEAD)";

    let switches: Vec<(&str, &str, i64)> = inside
        .iter()
        .filter_map(|m| {
            let (from, to) = m
                .what
                .strip_prefix("checkout: moving from ")?
                .split_once(" to ")?;
            Some((from, to, m.at))
        })
        .collect();
    if let (Some(first), Some(last)) = (switches.first(), switches.last()) {
        if first.0 != last.1 {
            let mut event = Event::new("project", Kind::Project, Act::Updated, "branch", last.2)
                .versions(Some(name(first.0)), Some(name(last.1)))
                .why(why);
            if switches.len() > 1 {
                event.notes.push(format!("{} switches", switches.len()));
            }
            found.events.push(event);
        }
    }
    let Some(base) = base else {
        return found;
    };
    if base.bytes().all(|b| b == b'0') {
        if let Some(first) = inside.first() {
            let word = if first.what.starts_with("clone") {
                "cloned"
            } else {
                "created"
            };
            found.events.push(
                Event::new(
                    "project",
                    Kind::Project,
                    Act::Happened,
                    "repository",
                    first.at,
                )
                .note(word)
                .why(why),
            );
        }
        return found;
    }
    if let Some(last) = inside.last().filter(|m| m.new != base) {
        let range = format!("{base}..HEAD");
        let count = git(&top, &["rev-list", "--count", &range, "--"])
            .and_then(|c| c.trim().parse::<u64>().ok())
            .filter(|n| *n > 0);
        if let Some(n) = count {
            let mut event = Event::new("project", Kind::Project, Act::Updated, "HEAD", last.at)
                .versions(Some(short(&base)), Some(short(&last.new)))
                .why(why);
            event.notes.push(plural(n, "new commit"));
            if inside.iter().any(|m| m.what.starts_with("pull")) {
                event.notes.push("pulled".into());
            }
            found.events.push(event);
        }
    }
    let diff = no_filters(ctx, &top, &git_dir).map(|off| {
        let mut args: Vec<&str> = off.iter().map(String::as_str).collect();
        args.extend([
            "-c",
            "core.quotePath=false",
            "diff",
            "--raw",
            "--no-ext-diff",
            "--no-renames",
            // Looking into a submodule would use the submodule's config.
            "--ignore-submodules=dirty",
            "--abbrev=40",
            &base,
            "--",
        ]);
        git(&top, &args)
    });
    match diff {
        Some(Some(diff)) => tracked(ctx, &top, &base, &diff, &mut found),
        None => found
            .notes
            .push("project: its git config has odd filters, lockfiles not compared".into()),
        Some(None) => found
            .notes
            .push(if super::path::find(ctx, "git").is_empty() {
                "project: git isn't in PATH, lockfiles not compared".into()
            } else {
                "project: git gave no answer, lockfiles not compared".into()
            }),
    }
    env_files(ctx, &top, &mut found);
    found
}

fn short(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// Commit ids in checkout messages are long; branch names are not.
fn name(reference: &str) -> String {
    if reference.len() == 40 && reference.bytes().all(|b| b.is_ascii_hexdigit()) {
        short(reference)
    } else {
        reference.to_string()
    }
}

pub fn plural(n: u64, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// When HEAD last moved within the window, from where, to where. `None` when it
/// ended where it began.
pub fn head_moved(ctx: &Ctx, git_dir: &Path) -> Option<(i64, String, String)> {
    let moves = reflog(&ctx.fs.tail(git_dir.join("logs/HEAD"), 1 << 20)?);
    let mut inside = moves
        .iter()
        .filter(|m| ctx.in_window(m.at) && m.old != m.new);
    let first = inside.next()?;
    let last = inside.next_back().unwrap_or(first);
    let cloned = first.old.trim_start_matches('0').is_empty();
    (first.old != last.new && !cloned).then(|| (last.at, first.old.clone(), last.new.clone()))
}

/// `old new Name <mail> 1700000000 +0100<TAB>checkout: moving from a to b`
fn reflog(text: &str) -> Vec<Move> {
    text.lines()
        .filter_map(|line| {
            let (head, what) = line.split_once('\t').unwrap_or((line, ""));
            let mut ids = head.splitn(3, ' ');
            let (old, new, who) = (ids.next()?, ids.next()?, ids.next()?);
            let mut tail = who.rsplit(' ');
            tail.next()?; // the zone
                          // These become arguments of git, and `--output=x` is not an id.
            let id = |t: &str| t.len() >= 40 && t.bytes().all(|b| b.is_ascii_hexdigit());
            if !id(old) || !id(new) {
                return None;
            }
            Some(Move {
                at: tail.next()?.parse().ok()?,
                old: old.into(),
                new: new.into(),
                what: what.into(),
            })
        })
        .collect()
}

/// `:100644 100644 <old> <new> M<TAB>path`
fn tracked(ctx: &Ctx, top: &Path, base: &str, diff: &str, found: &mut Found) {
    let mut locks = 0;
    for line in diff.lines() {
        let Some((head, file)) = line.split_once('\t') else {
            continue;
        };
        let parts: Vec<&str> = head.split(' ').collect();
        let [old_mode, new_mode, old, new, status] = parts[..] else {
            continue;
        };
        if file.contains("node_modules/") || file.contains("vendor/") {
            continue;
        }
        let path = top.join(file);
        let at = ctx
            .fs
            .stat(&path)
            .map_or(ctx.now, |s| s.written.min(ctx.now));
        // Changed against the old commit but written long ago: uncommitted
        // work from before the window.
        if at < ctx.start && status != "D" {
            continue;
        }
        let base_name = file.rsplit('/').next().unwrap_or(file);
        if old_mode.ends_with("160000") || new_mode == "160000" {
            found.events.push(
                Event::new("project", Kind::Project, Act::Updated, file, at)
                    .versions(
                        Some(short(old)),
                        Some(short(new)).filter(|n| !n.starts_with("0000")),
                    )
                    .note("submodule")
                    .why("git diff"),
            );
        } else if let Some(parse) = lockfile(base_name) {
            locks += 1;
            if locks > 12 {
                continue;
            }
            let before = git(top, &["show", &format!("{base}:{file}")]).unwrap_or_default();
            let after = ctx.fs.text(&path).unwrap_or_default();
            let moved = moved(&parse(&before), &parse(&after));
            if moved.is_empty() {
                continue;
            }
            let mut event = Event::new("project", Kind::Project, Act::Edited, file, at)
                .note(if moved.len() == 1 {
                    "1 dependency moved".into()
                } else {
                    format!("{} dependencies moved", moved.len())
                })
                .why(format!("git, compared with {}", short(base)))
                .path(&path);
            event.diff = moved;
            found.events.push(event);
        } else if build_config(file, base_name) {
            let act = match status.chars().next() {
                Some('A') => Act::Installed,
                Some('D') => Act::Removed,
                _ => Act::Edited,
            };
            found.events.push(
                Event::new("project", Kind::Project, act, file, at)
                    .note("build config")
                    .why(format!("git, compared with {}", short(base)))
                    .path(&path),
            );
        }
    }
}

fn build_config(file: &str, name: &str) -> bool {
    matches!(
        name,
        "package.json"
            | "tsconfig.json"
            | "Cargo.toml"
            | "build.rs"
            | "Makefile"
            | "CMakeLists.txt"
            | "Dockerfile"
            | "compose.yml"
            | "compose.yaml"
            | "docker-compose.yml"
            | "docker-compose.yaml"
            | "pyproject.toml"
            | "setup.py"
            | "setup.cfg"
            | "requirements.txt"
            | "go.mod"
            | "Gemfile"
            | "build.gradle"
            | "build.gradle.kts"
            | "gradle.properties"
            | "settings.gradle"
            | "pom.xml"
            | "rust-toolchain"
            | "rust-toolchain.toml"
            | ".nvmrc"
            | ".node-version"
            | ".python-version"
            | ".ruby-version"
            | ".tool-versions"
            | "mise.toml"
            | ".npmrc"
            | "pnpm-workspace.yaml"
            | "turbo.json"
            | ".gitmodules"
            | "flake.nix"
            | "justfile"
    ) || file.starts_with(".github/workflows/")
        || file.starts_with(".cargo/")
        || [".config.js", ".config.ts", ".config.mjs", ".config.cjs"]
            .iter()
            .any(|e| name.ends_with(e))
}

/// `.env` files are usually ignored by git, so look for them. Name and date only.
fn env_files(ctx: &Ctx, top: &Path, found: &mut Found) {
    let mut dirs = vec![top.to_path_buf()];
    if ctx.cwd != top {
        dirs.push(ctx.cwd.clone());
    }
    for dir in dirs {
        for entry in ctx.fs.list(&dir) {
            if !entry.name.starts_with(".env") || entry.is_dir {
                continue;
            }
            let Some(stat) = ctx.fs.stat(&entry.path) else {
                continue;
            };
            if ctx.in_window(stat.written) {
                let shown = entry
                    .path
                    .strip_prefix(top)
                    .unwrap_or(&entry.path)
                    .display()
                    .to_string();
                found.events.push(
                    Event::new("project", Kind::Project, Act::Edited, shown, stat.written)
                        .note("contents not read")
                        .why("date of the file")
                        .path(&entry.path),
                );
            }
        }
    }
}

type Versions = BTreeMap<String, BTreeSet<String>>;

fn lockfile(name: &str) -> Option<fn(&str) -> Versions> {
    Some(match name {
        "Cargo.lock" | "poetry.lock" | "uv.lock" | "pdm.lock" => toml_packages,
        "package-lock.json" | "npm-shrinkwrap.json" => npm_lock,
        "pnpm-lock.yaml" => pnpm_lock,
        "yarn.lock" => yarn_lock,
        "bun.lock" => bun_lock,
        "go.sum" => go_sum,
        "Gemfile.lock" => gemfile_lock,
        "composer.lock" => composer_lock,
        _ => return None,
    })
}

fn put(map: &mut Versions, name: &str, version: &str) {
    if !name.is_empty() && !version.is_empty() {
        map.entry(name.into()).or_default().insert(version.into());
    }
}

/// `x 1.0 -> 1.1`, `+ y 2.0`, `- z 3.1`, by name.
fn moved(before: &Versions, after: &Versions) -> Vec<String> {
    let mut out = Vec::new();
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let empty = BTreeSet::new();
    for name in names {
        let old = before.get(name).unwrap_or(&empty);
        let new = after.get(name).unwrap_or(&empty);
        let gone: Vec<&str> = old.difference(new).map(String::as_str).collect();
        let come: Vec<&str> = new.difference(old).map(String::as_str).collect();
        match (gone.is_empty(), come.is_empty()) {
            (true, true) => {}
            (false, false) => {
                out.push(format!("{name} {} -> {}", gone.join(", "), come.join(", ")))
            }
            (true, false) => out.push(format!("+ {name} {}", come.join(", "))),
            (false, true) => out.push(format!("- {name} {}", gone.join(", "))),
        }
    }
    // Moves say more than additions.
    out.sort_by_key(|l| l.starts_with(['+', '-']));
    out
}

/// Cargo, Poetry and uv write the same `[[package]]` blocks.
fn toml_packages(text: &str) -> Versions {
    let mut map = Versions::new();
    let mut name = "";
    for line in text.lines() {
        if line.starts_with('[') {
            name = "";
        } else if let Some(v) = line.strip_prefix("name = ") {
            name = v.trim_matches('"');
        } else if let Some(v) = line.strip_prefix("version = ") {
            put(&mut map, name, v.trim_matches('"'));
        }
    }
    map
}

fn npm_lock(text: &str) -> Versions {
    let mut map = Versions::new();
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        return map;
    };
    for (path, info) in json["packages"].as_object().into_iter().flatten() {
        if let Some((_, name)) = path.rsplit_once("node_modules/") {
            put(&mut map, name, info["version"].as_str().unwrap_or(""));
        }
    }
    // Version 1 of the format.
    for (name, info) in json["dependencies"].as_object().into_iter().flatten() {
        put(&mut map, name, info["version"].as_str().unwrap_or(""));
    }
    map
}

/// `  '@scope/name@1.2.3':` or `  /name@1.2.3(peer@1):` under `packages:`.
fn pnpm_lock(text: &str) -> Versions {
    let mut map = Versions::new();
    let mut inside = false;
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        if !line.starts_with(' ') {
            inside = line.starts_with("packages:") || line.starts_with("snapshots:");
        } else if inside && line.starts_with("  ") && !line.starts_with("   ") {
            let key = line.trim().trim_end_matches(':').trim_matches('\'');
            let key = key.split('(').next().unwrap_or(key).trim_start_matches('/');
            if let Some((name, version)) = key.rsplit_once('@') {
                put(&mut map, name, version);
            }
        }
    }
    map
}

/// `"name@^1.0.0", name@^1.1.0:` and then `  version "1.1.2"` (or `version: 1.1.2`).
fn yarn_lock(text: &str) -> Versions {
    let mut map = Versions::new();
    let mut name = String::new();
    for line in text.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if !line.starts_with(' ') {
            let first = line.split(',').next().unwrap_or("");
            let first = first.trim_matches(['"', ':', ' ']);
            let at = first.char_indices().skip(1).find(|(_, c)| *c == '@');
            name = at.map_or("", |(i, _)| &first[..i]).to_string();
        } else if let Some(v) = line.strip_prefix("  version") {
            put(&mut map, &name, v.trim_matches([':', ' ', '"']));
        }
    }
    map
}

/// `    "name": ["name@1.2.3", ...],`
fn bun_lock(text: &str) -> Versions {
    let mut map = Versions::new();
    for line in text.lines() {
        let Some((_, rest)) = line.split_once("\": [\"") else {
            continue;
        };
        let spec = rest.split('"').next().unwrap_or("");
        if let Some((name, version)) = spec.rsplit_once('@') {
            put(&mut map, name, version);
        }
    }
    map
}

/// `module v1.2.3 h1:...`; the `/go.mod` lines name versions that aren't used.
fn go_sum(text: &str) -> Versions {
    let mut map = Versions::new();
    for line in text.lines() {
        let mut words = line.split(' ');
        if let (Some(name), Some(version)) = (words.next(), words.next()) {
            if !version.ends_with("/go.mod") {
                put(&mut map, name, version.trim_start_matches('v'));
            }
        }
    }
    map
}

/// `    rails (7.1.2)`
fn gemfile_lock(text: &str) -> Versions {
    let mut map = Versions::new();
    for line in text.lines() {
        if line.starts_with("    ") && !line.starts_with("     ") {
            if let Some((name, version)) = line.trim().split_once(" (") {
                put(&mut map, name, version.trim_end_matches(')'));
            }
        }
    }
    map
}

fn composer_lock(text: &str) -> Versions {
    let mut map = Versions::new();
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        return map;
    };
    for list in ["packages", "packages-dev"] {
        for package in json[list].as_array().into_iter().flatten() {
            put(
                &mut map,
                package["name"].as_str().unwrap_or(""),
                package["version"].as_str().unwrap_or(""),
            );
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(map: &Versions, name: &str) -> String {
        map.get(name)
            .map(|v| v.iter().cloned().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    }

    #[test]
    fn lockfiles() {
        let cargo = toml_packages(
            "version = 4\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.1\"\n\n[[package]]\nname = \"syn\"\nversion = \"2.0.0\"\n",
        );
        assert_eq!(one(&cargo, "serde"), "1.0.1");
        assert_eq!(cargo.len(), 2);
        let npm = npm_lock(
            r#"{"packages":{"":{"version":"9"},"node_modules/a":{"version":"1.0.0"},"node_modules/b/node_modules/@x/a":{"version":"2.0.0"}}}"#,
        );
        assert_eq!(one(&npm, "a"), "1.0.0");
        assert_eq!(one(&npm, "@x/a"), "2.0.0");
        let pnpm = pnpm_lock(
            "lockfileVersion: '9.0'\n\npackages:\n\n  '@x/a@1.0.0':\n    resolution: {integrity: z}\n\n  b@2.0.0(c@1.0.0):\n    x: y\n",
        );
        assert_eq!(one(&pnpm, "@x/a"), "1.0.0");
        assert_eq!(one(&pnpm, "b"), "2.0.0");
        let yarn = yarn_lock(
            "# yarn lockfile v1\n\n\"@x/a@^1.0.0\", \"@x/a@^1.1.0\":\n  version \"1.1.2\"\n\nb@^2:\n  version \"2.0.0\"\n  dependencies:\n    c \"^1\"\n",
        );
        assert_eq!(one(&yarn, "@x/a"), "1.1.2");
        assert_eq!(one(&yarn, "b"), "2.0.0");
        let bun =
            bun_lock("  \"packages\": {\n    \"a\": [\"a@1.0.0\", \"\", {}, \"sha\"],\n  }\n");
        assert_eq!(one(&bun, "a"), "1.0.0");
        let go = go_sum("example.com/a v1.2.3 h1:x=\nexample.com/a v1.2.3/go.mod h1:y=\n");
        assert_eq!(one(&go, "example.com/a"), "1.2.3");
        let gems =
            gemfile_lock("GEM\n  specs:\n    rails (7.1.2)\n      rack (>= 2)\n    rack (3.0)\n");
        assert_eq!(one(&gems, "rails"), "7.1.2");
        assert_eq!(gems.len(), 2);
    }

    #[test]
    fn what_moved() {
        let a = toml_packages("name = \"a\"\nversion = \"1\"\nname = \"b\"\nversion = \"1\"\n");
        let b = toml_packages("name = \"a\"\nversion = \"2\"\nname = \"c\"\nversion = \"1\"\n");
        assert_eq!(moved(&a, &b), ["a 1 -> 2", "- b 1", "+ c 1"]);
        assert!(moved(&a, &a).is_empty());
    }

    #[test]
    fn reflog_lines() {
        let log = "0000000000000000000000000000000000000000 1111111111111111111111111111111111111111 A B <a@b> 1700000000 +0100\tclone: from x\nbroken\n1111111111111111111111111111111111111111 2222222222222222222222222222222222222222 A B <a@b> 1700000100 +0100\tcheckout: moving from main to fix\n";
        let moves = reflog(log);
        assert_eq!(moves.len(), 2);
        assert_eq!(moves[1].at, 1_700_000_100);
        assert!(moves[1].what.ends_with("to fix"));
    }
}

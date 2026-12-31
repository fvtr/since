//! A small memory between runs, so next time there is an old version to show.
//!
//! One gzipped JSON per state, named after the first and the last second it
//! was seen: `1798700000-1798790000.json.gz`. A run that finds nothing new only
//! renames the last file. Config text is redacted before it gets here and
//! credentials files are a salted hash.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::ctx::{Ctx, Os};

const DAY: i64 = 86_400;
const MAX_AGE: i64 = 120 * DAY;
const MAX_COUNT: usize = 60;
const MAX_BYTES: u64 = 16 << 20;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Thing {
    pub name: String,
    pub version: Option<String>,
    pub kind: String,
    pub mark: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Remembered {
    pub hash: String,
    pub kind: String,
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub first: i64,
    pub last: i64,
    /// source -> id -> thing
    pub items: BTreeMap<String, BTreeMap<String, Thing>>,
    pub facts: BTreeMap<String, String>,
    pub files: BTreeMap<String, Remembered>,
}

impl Thing {
    pub fn same(&self, other: &Thing) -> bool {
        self.version == other.version && self.mark == other.mark
    }
}

impl Snapshot {
    fn same_state(&self, other: &Snapshot) -> bool {
        self.items == other.items && self.facts == other.facts && self.files == other.files
    }

    fn to_json(&self) -> Value {
        let mut items = Map::new();
        for (source, things) in &self.items {
            let list: Map<String, Value> = things
                .iter()
                .map(|(id, t)| (id.clone(), json!([t.name, t.version, t.kind, t.mark])))
                .collect();
            items.insert(source.clone(), Value::Object(list));
        }
        let files: Map<String, Value> = self
            .files
            .iter()
            .map(|(p, f)| (p.clone(), json!([f.hash, f.kind, f.text])))
            .collect();
        json!({ "v": 1, "items": items, "facts": self.facts, "files": files })
    }

    fn from_json(value: &Value, first: i64, last: i64) -> Option<Snapshot> {
        if value["v"] != 1 {
            return None;
        }
        let text = |v: &Value| v.as_str().map(str::to_string);
        let mut snap = Snapshot {
            first,
            last,
            ..Snapshot::default()
        };
        for (source, things) in value["items"].as_object()? {
            let list = things
                .as_object()?
                .iter()
                .filter_map(|(id, t)| {
                    Some((
                        id.clone(),
                        Thing {
                            name: text(&t[0])?,
                            version: text(&t[1]),
                            kind: text(&t[2])?,
                            mark: text(&t[3]),
                        },
                    ))
                })
                .collect();
            snap.items.insert(source.clone(), list);
        }
        for (name, fact) in value["facts"].as_object()? {
            snap.facts.insert(name.clone(), text(fact)?);
        }
        for (path, file) in value["files"].as_object()? {
            snap.files.insert(
                path.clone(),
                Remembered {
                    hash: text(&file[0])?,
                    kind: text(&file[1])?,
                    text: text(&file[2]),
                },
            );
        }
        Some(snap)
    }
}

/// The folder, whether it exists or not.
pub fn folder(ctx: &Ctx) -> PathBuf {
    // The demo and the tests say where; nothing else needs to.
    if let Some(dir) = ctx.var_dir("SINCE_STATE") {
        return dir;
    }
    match ctx.os {
        Os::Mac => ctx.home("Library/Application Support/since"),
        Os::Linux => ctx
            .var_dir("XDG_STATE_HOME")
            .unwrap_or_else(|| ctx.home(".local/state"))
            .join("since"),
        Os::Windows => ctx.local_app_data().join("since"),
    }
}

/// `123-456.json.gz`
fn stamps(name: &str) -> Option<(i64, i64)> {
    let (first, last) = name.strip_suffix(".json.gz")?.split_once('-')?;
    let (first, last) = (first.parse().ok()?, last.parse().ok()?);
    (first <= last).then_some((first, last))
}

fn list(dir: &Path) -> Vec<(i64, i64, PathBuf)> {
    let mut found: Vec<(i64, i64, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let (first, last) = stamps(&e.file_name().to_string_lossy())?;
            Some((first, last, e.path()))
        })
        .collect();
    found.sort();
    found
}

fn load(path: &Path, first: i64, last: i64) -> Option<Snapshot> {
    let bytes = fs::read(path).ok()?;
    let mut text = Vec::new();
    flate2::read::GzDecoder::new(&bytes[..])
        .take(64 << 20)
        .read_to_end(&mut text)
        .ok()?;
    Snapshot::from_json(&serde_json::from_slice(&text).ok()?, first, last)
}

/// The last state from before the window, then every one inside it.
/// Damaged files are skipped.
pub fn past(dir: &Path, start: i64, now: i64) -> Vec<Snapshot> {
    let all = list(dir);
    let base = all.iter().rposition(|(first, ..)| *first <= start);
    all.iter()
        .skip(base.unwrap_or(0))
        // A clock that was set back leaves files from the future.
        .filter(|(first, ..)| *first <= now)
        .filter_map(|(first, last, path)| load(path, *first, *last))
        .collect()
}

/// Makes a hash useless to anyone who only has the snapshot.
pub fn salt(dir: &Path) -> Vec<u8> {
    fs::read(dir.join("salt"))
        .ok()
        .filter(|s| s.len() == 32)
        .unwrap_or_else(|| {
            use std::hash::{BuildHasher, Hasher};
            // RandomState takes its keys from the system's random source.
            (0..4)
                .flat_map(|_| {
                    std::collections::hash_map::RandomState::new()
                        .build_hasher()
                        .finish()
                        .to_le_bytes()
                })
                .collect()
        })
}

pub fn hash(salt: &[u8], bytes: &[u8]) -> String {
    let digest = Sha256::new()
        .chain_update(salt)
        .chain_update(bytes)
        .finalize();
    digest[..12].iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes the current state. Errors are for the caller to mention quietly.
pub fn save(dir: &Path, salt: &[u8], mut snap: Snapshot) -> std::io::Result<()> {
    private_dir(dir)?;
    let salt_path = dir.join("salt");
    if fs::read(&salt_path).map_or(true, |s| s != salt) {
        write_private(&salt_path, salt)?;
    }
    let all = list(dir);
    let latest = all.iter().rfind(|(_, last, _)| *last <= snap.last);
    if let Some((first, last, path)) = latest {
        if let Some(before) = load(path, *first, *last) {
            // Other kinds of terminals keep their own PATH facts.
            for (name, fact) in &before.facts {
                snap.facts
                    .entry(name.clone())
                    .or_insert_with(|| fact.clone());
            }
            if before.same_state(&snap) {
                let renamed = dir.join(format!("{first}-{}.json.gz", snap.last));
                return fs::rename(path, renamed);
            }
        }
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(snap.to_json().to_string().as_bytes())?;
    let name = format!("{}-{}.json.gz", snap.first, snap.last);
    write_private(&dir.join(name), &gz.finish()?)?;
    prune(dir, snap.last);
    Ok(())
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode(0o700);
        builder.create(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    builder.create(dir)
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.{}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = options
        .open(&temp)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Old ones go; of too many, the ones closest to a neighbour go first.
fn prune(dir: &Path, now: i64) {
    let mut all = list(dir);
    all.retain(|(_, last, path)| {
        let old = now - last > MAX_AGE;
        if old {
            let _ = fs::remove_file(path);
        }
        !old
    });
    while all.len() > MAX_COUNT {
        let closest = (1..all.len() - 1).min_by_key(|i| all[i + 1].0 - all[i - 1].1);
        let Some(i) = closest else { break };
        let _ = fs::remove_file(&all.remove(i).2);
    }
    let size = |p: &PathBuf| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let mut total: u64 = all.iter().map(|(_, _, p)| size(p)).sum();
    while total > MAX_BYTES && all.len() > 1 {
        let (_, _, path) = all.remove(0);
        total -= size(&path);
        let _ = fs::remove_file(path);
    }
}

/// `--forget`: removes what `save` wrote, and the folder if that empties it.
pub fn forget(dir: &Path) -> std::io::Result<usize> {
    let all = list(dir);
    for (_, _, path) in &all {
        fs::remove_file(path)?;
    }
    match fs::remove_file(dir.join("salt")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let _ = fs::remove_dir(dir);
    Ok(all.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("since-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn snap(at: i64, version: &str) -> Snapshot {
        let mut s = Snapshot {
            first: at,
            last: at,
            ..Snapshot::default()
        };
        s.items.entry("homebrew".into()).or_default().insert(
            "node".into(),
            Thing {
                name: "node".into(),
                version: Some(version.into()),
                kind: "runtime".into(),
                mark: None,
            },
        );
        s
    }

    #[test]
    fn the_same_state_is_one_file() {
        let dir = dir("same");
        let salt = salt(&dir);
        for (at, version) in [(100, "1"), (200, "1"), (300, "2"), (400, "2")] {
            save(&dir, &salt, snap(at, version)).unwrap();
        }
        let names: Vec<_> = list(&dir).into_iter().map(|(a, b, _)| (a, b)).collect();
        assert_eq!(names, [(100, 200), (300, 400)]);
        assert_eq!(past(&dir, 150, 500).len(), 2);
        assert_eq!(past(&dir, 350, 500).len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            for (_, _, path) in list(&dir) {
                assert_eq!(mode(&path), 0o600);
            }
        }
        assert_eq!(forget(&dir).unwrap(), 2);
        assert!(!dir.exists());
        assert_eq!(forget(&dir).unwrap(), 0);
    }

    #[test]
    fn damaged_and_foreign_files_are_skipped() {
        let dir = dir("damaged");
        let salt = salt(&dir);
        save(&dir, &salt, snap(100, "1")).unwrap();
        fs::write(dir.join("200-300.json.gz"), b"not gzip").unwrap();
        fs::write(dir.join("notes.txt"), b"mine").unwrap();
        assert_eq!(past(&dir, 0, 1000).len(), 1);
        save(&dir, &salt, snap(400, "2")).unwrap();
        forget(&dir).unwrap();
        assert!(dir.join("notes.txt").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn never_more_than_the_limit() {
        let dir = dir("limit");
        let salt = salt(&dir);
        for i in 0..80 {
            save(&dir, &salt, snap(1000 + i * 60, &i.to_string())).unwrap();
        }
        let left = list(&dir);
        assert_eq!(left.len(), MAX_COUNT);
        // The oldest and the newest stay.
        assert_eq!(left[0].0, 1000);
        assert_eq!(left.last().unwrap().0, 1000 + 79 * 60);
        fs::remove_dir_all(&dir).unwrap();
    }
}

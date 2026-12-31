//! Where to look: the machine's root, home, PATH, clock.
//!
//! Every source reads files through [`Fs`], so the whole tool can be pointed
//! at a made-up machine in a folder. That is how the tests and the demo work.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant, UNIX_EPOCH};

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

impl Os {
    pub fn here() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

/// Files bigger than this are never read whole.
const BIGGEST: u64 = 64 << 20;

#[derive(Clone, Debug, Default)]
pub struct Fs {
    /// `None` on the real machine.
    root: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug)]
pub struct Stat {
    /// When the contents were last written.
    pub written: i64,
    /// When this file turned up here. Archives and installers set `written`
    /// to whatever they like; they can't fake this one.
    pub arrived: i64,
    pub size: u64,
    pub is_dir: bool,
    pub is_file: bool,
    pub is_link: bool,
    pub executable: bool,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_link: bool,
}

impl Fs {
    pub fn at(root: Option<PathBuf>) -> Fs {
        Fs { root }
    }

    /// The path on disk for a path on the machine being looked at.
    fn real(&self, path: &Path) -> PathBuf {
        match &self.root {
            None => path.to_path_buf(),
            Some(root) => {
                let inside: PathBuf = path
                    .components()
                    .filter(|c| matches!(c, Component::Normal(_)))
                    .collect();
                root.join(inside)
            }
        }
    }

    pub fn read(&self, path: impl AsRef<Path>) -> Option<Vec<u8>> {
        let path = self.follow(path.as_ref())?;
        let meta = fs::metadata(&path).ok()?;
        // Never open pipes and devices: that could wait forever.
        if !meta.is_file() || meta.len() > BIGGEST {
            return None;
        }
        fs::read(path).ok()
    }

    pub fn text(&self, path: impl AsRef<Path>) -> Option<String> {
        Some(String::from_utf8_lossy(&self.read(path)?).into_owned())
    }

    /// The last `max` bytes: logs grow, and the news is at the end.
    pub fn tail(&self, path: impl AsRef<Path>, max: u64) -> Option<String> {
        use std::io::{Seek, SeekFrom};
        let path = self.follow(path.as_ref())?;
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let mut file = File::open(path).ok()?;
        let cut = meta.len().saturating_sub(max);
        file.seek(SeekFrom::Start(cut)).ok()?;
        let mut bytes = Vec::new();
        file.take(max).read_to_end(&mut bytes).ok()?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if cut == 0 {
            return Some(text);
        }
        text.split_once('\n').map(|(_, rest)| rest.to_string())
    }

    /// Opens a regular file for reading pieces of it.
    pub fn open(&self, path: impl AsRef<Path>) -> Option<File> {
        let path = self.follow(path.as_ref())?;
        fs::metadata(&path).ok().filter(|m| m.is_file())?;
        File::open(path).ok()
    }

    /// What is in a folder, by name. Empty when it can't be read.
    pub fn list(&self, dir: impl AsRef<Path>) -> Vec<Entry> {
        let dir = dir.as_ref();
        let Some(real) = self.follow(dir) else {
            return Vec::new();
        };
        let Ok(read) = fs::read_dir(real) else {
            return Vec::new();
        };
        let mut found: Vec<Entry> = read
            .flatten()
            .filter_map(|e| {
                let kind = e.file_type().ok()?;
                let name = e.file_name().to_string_lossy().into_owned();
                Some(Entry {
                    path: dir.join(e.file_name()),
                    is_dir: kind.is_dir(),
                    is_link: kind.is_symlink(),
                    name,
                })
            })
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        found
    }

    /// Sub-folders only (a link to a folder counts), without hidden ones.
    pub fn dirs(&self, dir: impl AsRef<Path>) -> Vec<Entry> {
        let mut found = self.list(dir);
        found.retain(|e| {
            !e.name.starts_with('.')
                && (e.is_dir || (e.is_link && self.stat(&e.path).is_some_and(|s| s.is_dir)))
        });
        found
    }

    pub fn exists(&self, path: impl AsRef<Path>) -> bool {
        self.stat(path).is_some()
    }

    pub fn stat(&self, path: impl AsRef<Path>) -> Option<Stat> {
        let path = self.follow(path.as_ref())?;
        Some(self.convert(&fs::metadata(path).ok()?))
    }

    /// The link itself, not what it points to.
    pub fn stat_link(&self, path: impl AsRef<Path>) -> Option<Stat> {
        let path = path.as_ref();
        let parent = self.follow(path.parent()?)?;
        let meta = fs::symlink_metadata(parent.join(path.file_name()?)).ok()?;
        Some(self.convert(&meta))
    }

    pub fn link_target(&self, path: impl AsRef<Path>) -> Option<PathBuf> {
        fs::read_link(self.real(path.as_ref())).ok()
    }

    /// The file a path ends up at, with every link followed.
    pub fn canonical(&self, path: impl AsRef<Path>) -> Option<PathBuf> {
        let path = path.as_ref();
        if self.root.is_none() {
            return fs::canonicalize(path).ok().map(plain);
        }
        let mut done = PathBuf::from("/");
        let mut todo: Vec<PathBuf> = split(path);
        let mut hops = 0;
        while let Some(part) = todo.pop() {
            if part.as_os_str() == ".." {
                done.pop();
                continue;
            }
            let next = done.join(&part);
            let real = self.real(&next);
            let meta = fs::symlink_metadata(&real).ok()?;
            if meta.file_type().is_symlink() {
                hops += 1;
                if hops > 40 {
                    return None;
                }
                let target = fs::read_link(&real).ok()?;
                if target.has_root() {
                    done = PathBuf::from("/");
                }
                todo.extend(split(&target));
            } else {
                done = next;
            }
        }
        Some(done)
    }

    /// On the real machine the system follows links; in a made-up one an
    /// absolute link has to stay inside the root.
    fn follow(&self, path: &Path) -> Option<PathBuf> {
        match self.root {
            None => Some(path.to_path_buf()),
            Some(_) => Some(self.real(&self.canonical(path)?)),
        }
    }

    fn convert(&self, meta: &fs::Metadata) -> Stat {
        let written = meta.modified().map(secs).unwrap_or(0);
        #[cfg(unix)]
        let (arrived, executable) = {
            use std::os::unix::fs::MetadataExt;
            // A hard link made elsewhere also moves ctime, so it says nothing
            // about files that have several.
            let shared = meta.is_file() && meta.nlink() > 1;
            let arrived = if self.root.is_some() || shared {
                written
            } else {
                meta.ctime()
            };
            (arrived, meta.mode() & 0o111 != 0)
        };
        #[cfg(not(unix))]
        let (arrived, executable) = {
            let created = meta.created().map(secs).unwrap_or(0);
            let arrived = if self.root.is_some() {
                written
            } else {
                created.max(written)
            };
            (arrived, true)
        };
        Stat {
            written,
            arrived,
            size: meta.len(),
            is_dir: meta.is_dir(),
            is_file: meta.is_file(),
            is_link: meta.file_type().is_symlink(),
            executable,
        }
    }
}

/// The folders that don't answer within a second. Asking for one on a network
/// drive that is gone can take minutes, and nothing can interrupt it.
/// `stuck` plays such a drive in tests.
fn silent(dirs: &[PathBuf], stuck: Option<PathBuf>) -> Vec<PathBuf> {
    let mut silent = Vec::new();
    let mut next = 0;
    while next < dirs.len() {
        let (tell, told) = std::sync::mpsc::channel();
        let (rest, stuck) = (dirs[next..].to_vec(), stuck.clone());
        std::thread::spawn(move || {
            for dir in rest {
                if stuck.as_ref().is_some_and(|s| dir.starts_with(s)) {
                    std::thread::sleep(Duration::from_secs(60));
                }
                let _ = fs::metadata(dir);
                if tell.send(()).is_err() {
                    return;
                }
            }
        });
        // After a few of them, less patience.
        let patience = if silent.len() < 3 { 1000 } else { 100 };
        while next < dirs.len() && told.recv_timeout(Duration::from_millis(patience)).is_ok() {
            next += 1;
        }
        if next < dirs.len() {
            silent.push(dirs[next].clone());
            next += 1;
        }
    }
    silent
}

fn split(path: &Path) -> Vec<PathBuf> {
    let mut parts: Vec<PathBuf> = path
        .components()
        .filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir))
        .map(|c| PathBuf::from(c.as_os_str()))
        .collect();
    parts.reverse();
    parts
}

/// `\\?\C:\x` is right but nobody wants to read it.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

fn secs(t: std::time::SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_secs()).unwrap_or(0),
    }
}

pub struct Ctx {
    pub os: Os,
    pub fs: Fs,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    /// The folders in PATH, in order, each once.
    pub path: Vec<PathBuf>,
    /// Folders in PATH that didn't answer: a network drive that is gone. They
    /// are not in `path`.
    pub silent: Vec<PathBuf>,
    pub start: i64,
    pub now: i64,
    pub tz: TimeZone,
    /// False for a made-up machine: don't ask this one's programs about it.
    pub live: bool,
    /// File names in the PATH folders (lower case on Windows): which folder,
    /// and the path. Built on first use.
    pub programs: OnceLock<HashMap<String, Vec<(usize, PathBuf)>>>,
}

impl Ctx {
    /// This machine, or the one in `SINCE_ROOT` (tests and the demo).
    pub fn from_env() -> Ctx {
        let env: BTreeMap<String, String> = std::env::vars_os()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();
        let root = env
            .get("SINCE_ROOT")
            .filter(|r| !r.is_empty())
            .map(PathBuf::from);
        let live = root.is_none();
        let os = match (live, env.get("SINCE_OS").map(String::as_str)) {
            (false, Some("mac")) => Os::Mac,
            (false, Some("linux")) => Os::Linux,
            _ => Os::here(),
        };
        let now = env
            .get("SINCE_NOW")
            .filter(|_| !live)
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| Timestamp::now().as_second());
        let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = env
            .get(home_var)
            .filter(|h| !h.is_empty())
            .map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let cwd = if live {
            std::env::current_dir().unwrap_or_else(|_| home.clone())
        } else {
            home.clone()
        };
        let mut ctx = Ctx {
            os,
            fs: Fs::at(root),
            home,
            cwd,
            env,
            path: Vec::new(),
            silent: Vec::new(),
            start: 0,
            now,
            tz: TimeZone::system(),
            live,
            programs: OnceLock::new(),
        };
        ctx.path = ctx.split_path(ctx.var("PATH").unwrap_or_default());
        let stuck = ctx.var_dir("SINCE_STUCK").filter(|_| !live);
        ctx.silent = silent(&ctx.path, stuck);
        ctx.path.retain(|d| !ctx.silent.contains(d));
        ctx
    }

    pub fn split_path(&self, value: &str) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for dir in std::env::split_paths(value) {
            // Without doubled and trailing separators.
            let dir: PathBuf = dir.components().collect();
            // An empty or relative entry means the current folder; it changes
            // with every `cd`, so it can't be compared over time.
            if dir.is_absolute() && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        dirs
    }

    pub fn var(&self, name: &str) -> Option<&str> {
        let hit = self.env.get(name).or_else(|| {
            // Windows doesn't care about case ("Path").
            (self.os == Os::Windows)
                .then(|| self.env.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)))
                .flatten()
                .map(|(_, v)| v)
        });
        hit.map(String::as_str).filter(|v| !v.is_empty())
    }

    pub fn var_dir(&self, name: &str) -> Option<PathBuf> {
        self.var(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }

    /// `~/x`
    pub fn home(&self, rest: &str) -> PathBuf {
        self.home.join(rest)
    }

    pub fn config_dir(&self) -> PathBuf {
        self.var_dir("XDG_CONFIG_HOME")
            .unwrap_or_else(|| self.home(".config"))
    }

    pub fn data_dir(&self) -> PathBuf {
        self.var_dir("XDG_DATA_HOME")
            .unwrap_or_else(|| self.home(".local/share"))
    }

    /// Where programs keep per-user files: Application Support, AppData, ...
    pub fn app_support(&self) -> PathBuf {
        match self.os {
            Os::Mac => self.home("Library/Application Support"),
            Os::Linux => self.config_dir(),
            Os::Windows => self
                .var_dir("APPDATA")
                .unwrap_or_else(|| self.home("AppData/Roaming")),
        }
    }

    /// Only on Windows.
    pub fn local_app_data(&self) -> PathBuf {
        self.var_dir("LOCALAPPDATA")
            .unwrap_or_else(|| self.home("AppData/Local"))
    }

    pub fn zoned(&self, at: i64) -> ZonedDateTime {
        Timestamp::from_second(at)
            .unwrap_or(Timestamp::UNIX_EPOCH)
            .to_zoned_datetime(self.tz.clone())
    }

    pub fn in_window(&self, at: i64) -> bool {
        at >= self.start
    }

    /// `~/.zshrc` instead of the long form.
    pub fn short(&self, path: impl AsRef<Path>) -> String {
        let path = path.as_ref();
        match path.strip_prefix(&self.home) {
            Ok(rest) if self.home.components().count() > 1 => {
                if rest.as_os_str().is_empty() {
                    "~".into()
                } else {
                    let separator = std::path::MAIN_SEPARATOR;
                    let rest = rest.display().to_string();
                    let rest = if cfg!(windows) {
                        rest.replace('/', "\\")
                    } else {
                        rest
                    };
                    format!("~{separator}{rest}")
                }
            }
            _ => path.display().to_string(),
        }
    }

    /// Runs a program and returns what it printed. Never waits longer than
    /// `limit`, never on a made-up machine.
    pub fn run(&self, program: &str, args: &[&str], limit: Duration) -> Option<String> {
        if !self.live {
            return None;
        }
        run_in(&self.cwd, program, args, limit)
    }

    /// The same, for programs that report "one of them wasn't found" as failure.
    pub fn run_anyway(&self, program: &str, args: &[&str], limit: Duration) -> Option<String> {
        if !self.live {
            return None;
        }
        start(&self.cwd, program, args, limit).map(|(_, text)| text)
    }
}

pub fn run_in(dir: &Path, program: &str, args: &[&str], limit: Duration) -> Option<String> {
    start(dir, program, args, limit)
        .filter(|(ok, _)| *ok)
        .map(|(_, text)| text)
}

/// Where a program is, by the full folders in `PATH` only. With `.` or
/// `node_modules/.bin` in `PATH`, a repository could bring its own `git`.
#[cfg(unix)]
fn trusted(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(program))
        .find(|file| {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Windows leaves that to the system, which doesn't look in the current folder.
#[cfg(not(unix))]
fn trusted(program: &str) -> Option<PathBuf> {
    Some(program.into())
}

fn start(dir: &Path, program: &str, args: &[&str], limit: Duration) -> Option<(bool, String)> {
    let mut child = Command::new(trusted(program)?)
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        bytes
    });
    let began = Instant::now();
    let mut nap = Duration::from_micros(200);
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break status;
        }
        if began.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(5));
    };
    let bytes = reader.join().ok()?;
    Some((
        status.success(),
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

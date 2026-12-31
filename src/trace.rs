//! `since yesterday ffmpeg`: finds the command the way a shell does, then
//! everything it needs: links, package, libraries, interpreter, the packages
//! it imports, configs. Then keeps the changes that touch that set.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::ctx::{Ctx, Os};
use crate::links::{self, Format, Lib};
use crate::model::{newer, Act, Event, Kind, Sure};
use crate::sources::lang::dist_info;
use crate::sources::path::find;
use crate::sources::{configs, project};

/// How something belongs to the command, most direct first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Rel {
    Itself,
    Interpreter,
    Library,
    Package,
    Helper,
    Config,
    Project,
    Everything,
}

#[derive(Clone, Debug)]
pub struct Node {
    /// Links followed.
    pub path: PathBuf,
    pub rel: Rel,
    /// The file that asked for this one; `None` for the command.
    pub by: Option<usize>,
    /// A folder: everything below it counts.
    pub folder: bool,
}

#[derive(Default, Debug)]
pub struct Trace {
    pub name: String,
    /// Every match in PATH, the first one is what runs.
    pub hits: Vec<PathBuf>,
    pub real: PathBuf,
    pub nodes: Vec<Node>,
    /// A library that isn't there, and the file that wants it.
    pub missing: Vec<(String, String)>,
    /// Libraries that belong to the system and change with it.
    pub system: HashSet<String>,
    /// The repository it runs from: its top folder and its git folder.
    pub checkout: Option<(PathBuf, PathBuf)>,
    seen: HashMap<PathBuf, usize>,
}

const MOST_FILES: usize = 3000;

/// `None` when there is no such command.
pub fn trace(ctx: &Ctx, name: &str) -> Option<Trace> {
    let as_path = Path::new(name);
    let hits = if name.contains(std::path::is_separator) {
        let path = if as_path.is_absolute() {
            as_path.to_path_buf()
        } else {
            ctx.cwd.join(as_path)
        };
        ctx.fs.stat(&path).filter(|s| s.is_file)?;
        vec![path]
    } else {
        find(ctx, name)
    };
    let first = hits.first()?.clone();
    let real = ctx.fs.canonical(&first)?;
    let short = as_path
        .file_name()
        .map_or_else(|| name.to_string(), |n| n.to_string_lossy().into_owned());
    let mut trace = Trace {
        name: short,
        hits,
        real: real.clone(),
        ..Trace::default()
    };
    let mut walk = Walk {
        ctx,
        trace: &mut trace,
        queue: VecDeque::new(),
        search: ld_folders(ctx),
        program_dir: real.parent().map(Path::to_path_buf).unwrap_or_default(),
        rpaths: HashMap::new(),
    };
    walk.add(&real, Rel::Itself, None, false);
    walk.package_of(&real, 0, Rel::Itself);
    walk.run();
    walk.behind_the_stub(&real);
    walk.checkout(&real);
    walk.run();
    walk.helpers();
    walk.run();
    walk.configs();
    Some(trace)
}

struct Walk<'a> {
    ctx: &'a Ctx,
    trace: &'a mut Trace,
    queue: VecDeque<usize>,
    /// Folders the ELF loader looks in.
    search: Vec<PathBuf>,
    program_dir: PathBuf,
    /// Mach-O: a library may use the rpaths of whoever loaded it.
    rpaths: HashMap<usize, Vec<PathBuf>>,
}

impl Walk<'_> {
    fn add(&mut self, path: &Path, rel: Rel, by: Option<usize>, folder: bool) -> Option<usize> {
        if let Some(i) = self.trace.seen.get(path).copied() {
            return Some(i);
        }
        if self.trace.nodes.len() >= MOST_FILES {
            return None;
        }
        let i = self.trace.nodes.len();
        self.trace.nodes.push(Node {
            path: path.to_path_buf(),
            rel,
            by,
            folder,
        });
        self.trace.seen.insert(path.to_path_buf(), i);
        if !folder {
            self.queue.push_back(i);
        }
        Some(i)
    }

    fn run(&mut self) {
        while let Some(i) = self.queue.pop_front() {
            let node = self.trace.nodes[i].clone();
            if node.rel >= Rel::Config {
                continue;
            }
            let Some(mut file) = self.ctx.fs.open(&node.path) else {
                continue;
            };
            if let Some(links) = links::read(&mut file) {
                if self.ctx.os == Os::Windows && self.started_by_a_shim(i, &node) {
                    continue;
                }
                self.binary(i, &node, &links);
                self.runtime_parts(i, &node);
            } else {
                self.script(i, &node, file);
            }
        }
    }

    /// Scoop and Chocolatey put a small program in PATH that starts the real
    /// one. Scoop writes down which, in a text file next to it.
    fn started_by_a_shim(&mut self, i: usize, node: &Node) -> bool {
        let ctx = self.ctx;
        let target = ctx
            .fs
            .text(node.path.with_extension("shim"))
            .and_then(|t| shim_target(&t))
            .or_else(|| {
                let bin = node.path.parent()?;
                let root = bin.parent()?;
                let ours = bin.file_name()?.eq_ignore_ascii_case("bin")
                    && root.file_name()?.eq_ignore_ascii_case("chocolatey");
                ours.then(|| chocolatey_target(ctx, root, &node.path))?
            });
        let Some(real) = target.and_then(|t| ctx.fs.canonical(t)) else {
            return false;
        };
        if let Some(at) = self.add(&real, Rel::Itself, Some(i), false) {
            self.package_of(&real, at, Rel::Itself);
        }
        true
    }

    /// `/usr/bin/git` and `/usr/bin/java` on macOS only start the real thing.
    fn behind_the_stub(&mut self, real: &Path) {
        if self.ctx.os != Os::Mac || !real.starts_with("/usr/bin") {
            return;
        }
        let Some(name) = real.file_name().map(PathBuf::from) else {
            return;
        };
        let loads = |t: &Trace, lib: &str| t.system.iter().any(|s| s.contains(lib));
        if loads(self.trace, "libxcselect") {
            let tools = tools_folder(self.ctx);
            for place in ["usr/bin", "Toolchains/XcodeDefault.xctoolchain/usr/bin"] {
                if let Some(path) = self.ctx.fs.canonical(tools.join(place).join(&name)) {
                    self.trace.real.clone_from(&path);
                    self.program_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                    self.add(&path, Rel::Itself, Some(0), false);
                    break;
                }
            }
        } else if loads(self.trace, "JavaLaunching") {
            if let Some(home) = java_home(self.ctx) {
                let path = home.join("bin").join(&name);
                if let Some(path) = self.ctx.fs.canonical(&path) {
                    self.trace.real.clone_from(&path);
                    self.program_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                    self.add(&home, Rel::Itself, Some(0), true);
                    self.add(&path, Rel::Itself, Some(0), false);
                }
            }
        }
    }

    /// Homebrew, nvm, pyenv and many private tools run from a git repository;
    /// a pull changes them.
    fn checkout(&mut self, real: &Path) {
        // Homebrew's own folder is a repository, what it installs isn't in it.
        if real.components().any(|c| {
            ["Cellar", "Caskroom", "node_modules"]
                .iter()
                .any(|n| c.as_os_str() == *n)
        }) {
            return;
        }
        let Some(dir) = real.parent() else { return };
        if let Some((top, git_dir)) = project::repository(self.ctx, dir) {
            // Everything in a home folder kept in git is not one program.
            if top != self.ctx.home {
                self.trace.checkout = Some((top, git_dir));
            }
        }
    }

    fn binary(&mut self, i: usize, node: &Node, found: &links::Links) {
        let dir = node
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut rpaths: Vec<PathBuf> = found.rpaths.iter().map(|r| self.expand(r, &dir)).collect();
        if found.format == Format::MachO || !found.runpath {
            if let Some(more) = node.by.and_then(|b| self.rpaths.get(&b)) {
                for path in more {
                    if !rpaths.contains(path) {
                        rpaths.push(path.clone());
                    }
                }
            }
        }
        self.rpaths.insert(i, rpaths.clone());
        if let Some(loader) = &found.interpreter {
            if let Some(real) = self.ctx.fs.canonical(loader) {
                self.add(&real, Rel::Library, Some(i), false);
            }
        }
        for lib in &found.libs {
            let hit = match found.format {
                Format::MachO => self.dylib(lib, &dir, &rpaths),
                Format::Elf => self.shared_object(lib, &rpaths, found.machine),
                Format::Pe => self.dll(lib),
            };
            match hit {
                Hit::File(path) => {
                    let real = self.ctx.fs.canonical(&path).unwrap_or(path);
                    self.add(&real, Rel::Library, Some(i), false);
                }
                Hit::System => {
                    self.trace.system.insert(lib.name.clone());
                }
                Hit::Missing if !lib.optional => {
                    let by = self.label(&node.path);
                    if !self.trace.missing.iter().any(|(l, _)| *l == lib.name) {
                        self.trace.missing.push((lib.name.clone(), by));
                    }
                }
                Hit::Missing => {}
            }
        }
    }

    fn expand(&self, rpath: &str, dir: &Path) -> PathBuf {
        let program = &self.program_dir;
        for (mark, base) in [
            ("@loader_path", dir),
            ("@executable_path", program),
            ("$ORIGIN", dir),
            ("${ORIGIN}", dir),
        ] {
            if let Some(rest) = rpath.strip_prefix(mark) {
                return base.join(rest.trim_start_matches('/'));
            }
        }
        PathBuf::from(rpath)
    }

    fn dylib(&self, lib: &Lib, dir: &Path, rpaths: &[PathBuf]) -> Hit {
        let name = lib.name.as_str();
        // These live in the shared cache, not on disk.
        let system = |p: &str| p.starts_with("/usr/lib/") || p.starts_with("/System/");
        if system(name) || name.starts_with("@rpath/libswift") {
            return Hit::System;
        }
        if let Some(rest) = name.strip_prefix("@rpath/") {
            for base in rpaths {
                let path = base.join(rest);
                if self.ctx.fs.exists(&path) {
                    return Hit::File(path);
                }
                if system(&path.to_string_lossy()) {
                    return Hit::System;
                }
            }
            // The loader also accepts a copy that is loaded already, so this
            // is not proof that something is broken.
            return Hit::System;
        }
        let path = self.expand(name, dir);
        if self.ctx.fs.exists(&path) {
            Hit::File(path)
        } else {
            Hit::Missing
        }
    }

    fn shared_object(&self, lib: &Lib, rpaths: &[PathBuf], machine: u32) -> Hit {
        if lib.name.contains('/') {
            let path = PathBuf::from(&lib.name);
            return if self.ctx.fs.exists(&path) {
                Hit::File(path)
            } else {
                Hit::Missing
            };
        }
        for dir in rpaths.iter().chain(&self.search) {
            let path = dir.join(&lib.name);
            let fits = || {
                let mut file = self.ctx.fs.open(&path)?;
                Some(links::read(&mut file)?.machine == machine)
            };
            if self.ctx.fs.exists(&path) && fits() == Some(true) {
                return Hit::File(path);
            }
        }
        Hit::Missing
    }

    fn dll(&self, lib: &Lib) -> Hit {
        let lower = lib.name.to_lowercase();
        if lower.starts_with("api-ms-") || lower.starts_with("ext-ms-") {
            return Hit::System;
        }
        let beside = self.program_dir.join(&lib.name);
        if self.ctx.fs.exists(&beside) {
            return Hit::File(beside);
        }
        let system = PathBuf::from(r"C:\Windows\System32");
        if self.ctx.fs.exists(system.join(&lib.name)) {
            return Hit::System;
        }
        for dir in &self.ctx.path {
            let path = dir.join(&lib.name);
            if self.ctx.fs.exists(&path) {
                return Hit::File(path);
            }
        }
        // Side-by-side assemblies and app packages have their own rules.
        Hit::System
    }

    /// Python loads a good part of itself later: `import ssl` opens a module
    /// that links to OpenSSL.
    fn runtime_parts(&mut self, i: usize, node: &Node) {
        let name = node
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !name.to_lowercase().starts_with("python") {
            return;
        }
        let Some(prefix) = node.path.parent().and_then(Path::parent) else {
            return;
        };
        for python in self.ctx.fs.dirs(prefix.join("lib")) {
            if !python.name.starts_with("python3") {
                continue;
            }
            for module in self.ctx.fs.list(python.path.join("lib-dynload")) {
                if module.name.contains(".so") {
                    self.add(&module.path, Rel::Library, Some(i), false);
                }
            }
            // Packages in there matter to scripts, not to python itself.
            if node.rel == Rel::Itself {
                if let Some(site) = self.ctx.fs.canonical(python.path.join("site-packages")) {
                    self.add(&site, Rel::Package, Some(i), true);
                }
            }
        }
        // A framework build starts a second program inside an app bundle.
        let inner = prefix.join("Resources/Python.app/Contents/MacOS/Python");
        if let Some(real) = self.ctx.fs.canonical(inner) {
            self.add(&real, Rel::Library, Some(i), false);
        }
    }

    fn script(&mut self, i: usize, node: &Node, mut file: std::fs::File) {
        use std::io::{Read, Seek};
        let mut bytes = Vec::new();
        // Looking for a program header has moved it past the `#!`.
        if file.rewind().is_err() {
            return;
        }
        if file
            .by_ref()
            .take(32 << 10)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.contains(&0)
        {
            return;
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let first = text.lines().next().unwrap_or("");
        let mut interpreter = None;
        if let Some(line) = first.strip_prefix("#!") {
            if let Some(path) = self.shebang(line) {
                interpreter = self.interpreter(i, &path);
            }
        }
        let lower = node.path.to_string_lossy().to_lowercase();
        if [".cmd", ".bat", ".ps1"].iter().any(|e| lower.ends_with(e)) {
            self.shim(i, node, &text);
            return;
        }
        let program = interpreter
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if program.starts_with("python") {
            if let Some(python) = interpreter {
                self.python_tool(i, &python);
            }
        } else if matches!(program.as_str(), "sh" | "bash" | "zsh" | "dash" | "ksh") {
            self.wrapper(i, &text);
        }
    }

    /// `#!/usr/bin/env -S node --flag` or `#!/path/to/python3`
    fn shebang(&self, line: &str) -> Option<PathBuf> {
        let mut words = line.split_whitespace();
        let program = words.next()?;
        if !program.ends_with("/env") {
            return Some(PathBuf::from(program));
        }
        let name = words.find(|w| !w.starts_with('-') && !w.contains('='))?;
        find(self.ctx, name).into_iter().next()
    }

    /// Returns the path before links, because a virtual environment is only
    /// visible there.
    fn interpreter(&mut self, i: usize, path: &Path) -> Option<PathBuf> {
        let real = self.ctx.fs.canonical(path)?;
        let at = self.add(&real, Rel::Interpreter, Some(i), false)?;
        self.package_of(&real, at, Rel::Interpreter);
        Some(path.to_path_buf())
    }

    /// npm and others put a small script next to the real thing:
    /// `"%dp0%\node_modules\cowsay\cli.js"`.
    fn shim(&mut self, i: usize, node: &Node, text: &str) {
        let Some(dir) = node.path.parent().map(Path::to_path_buf) else {
            return;
        };
        for piece in text.split(['"', '\'', '\r', '\n', ' ']) {
            let Some(rest) = piece
                .strip_prefix(r"%dp0%\")
                .or_else(|| piece.strip_prefix(r"%~dp0\"))
                .or_else(|| piece.strip_prefix("$basedir/"))
            else {
                continue;
            };
            let target = dir.join(rest.replace('/', "\\"));
            if let Some(real) = self.ctx.fs.canonical(&target) {
                let rel = if real
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("node.exe"))
                {
                    Rel::Interpreter
                } else {
                    Rel::Itself
                };
                if let Some(at) = self.add(&real, rel, Some(i), false) {
                    self.package_of(&real, at, rel);
                }
            }
        }
        if text.contains("node_modules") {
            if let Some(node) = find(self.ctx, "node").into_iter().next() {
                self.interpreter(i, &node);
            }
        }
    }

    /// Shell wrappers: `exec "/opt/homebrew/Cellar/x/1.0/libexec/x" "$@"`.
    fn wrapper(&mut self, i: usize, text: &str) {
        let stop = |c: char| c.is_whitespace() || "\"'`;()|&<>=:{}$".contains(c);
        let mut added = 0;
        for line in text.lines().filter(|l| !l.trim_start().starts_with('#')) {
            for word in line.split(stop) {
                if added >= 20 || !word.starts_with('/') || word.len() < 4 {
                    continue;
                }
                let path = Path::new(word);
                // Every script mentions these; they change with the system.
                if [
                    "/usr/bin",
                    "/bin",
                    "/dev",
                    "/tmp",
                    "/proc",
                    "/sys",
                    "/etc",
                    "/usr/sbin",
                ]
                .iter()
                .any(|d| path.starts_with(d))
                {
                    continue;
                }
                let Some(real) = self.ctx.fs.canonical(path) else {
                    continue;
                };
                let Some(stat) = self.ctx.fs.stat(&real) else {
                    continue;
                };
                if stat.is_file && stat.executable {
                    added += 1;
                    if let Some(at) = self.add(&real, Rel::Helper, Some(i), false) {
                        self.package_of(&real, at, Rel::Helper);
                    }
                } else if stat.is_dir && real.components().count() > 4 {
                    // JAVA_HOME and friends.
                    added += 1;
                    self.package_of(&real, i, Rel::Helper);
                }
            }
        }
    }

    /// A script started by Python: its virtual environment, or the packages
    /// its own package asks for.
    fn python_tool(&mut self, i: usize, python: &Path) {
        let Some(prefix) = python
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
        else {
            return;
        };
        let own_environment = self.ctx.fs.exists(prefix.join("pyvenv.cfg"));
        let mut sites = Vec::new();
        let real = self.ctx.fs.canonical(python);
        let bases = [
            Some(prefix),
            real.and_then(|r| Some(r.parent()?.parent()?.to_path_buf())),
        ];
        for base in bases.into_iter().flatten() {
            for lib in self.ctx.fs.dirs(base.join("lib")) {
                if lib.name.starts_with("python3") {
                    sites.push(lib.path.join("site-packages"));
                    sites.push(lib.path.join("dist-packages"));
                    // User installs go by the version of the interpreter.
                    sites.push(
                        self.ctx
                            .home(".local/lib")
                            .join(&lib.name)
                            .join("site-packages"),
                    );
                    let short = lib.name.trim_start_matches("python");
                    sites.push(
                        self.ctx
                            .home("Library/Python")
                            .join(short)
                            .join("lib/python/site-packages"),
                    );
                }
            }
            if own_environment {
                for site in &sites {
                    if let Some(real) = self.ctx.fs.canonical(site) {
                        self.add(&real, Rel::Package, Some(i), true);
                        self.native_modules(&real, i);
                    }
                }
                return;
            }
        }
        sites.dedup();
        let command = self.trace.name.clone();
        for site in sites {
            self.requirements(i, &site, &command);
        }
    }

    /// Starts at the package that provides the command and follows
    /// `Requires-Dist`.
    fn requirements(&mut self, i: usize, site: &Path, command: &str) {
        let mut infos: HashMap<String, PathBuf> = HashMap::new();
        for entry in self.ctx.fs.list(site) {
            if let Some((name, _)) = dist_info(&entry.name) {
                infos.insert(plain(name), entry.path.clone());
            }
        }
        let start = infos.iter().find(|(name, path)| {
            **name == plain(command)
                || self
                    .ctx
                    .fs
                    .text(path.join("entry_points.txt"))
                    .is_some_and(|t| {
                        t.lines()
                            .any(|l| l.split('=').next().is_some_and(|k| k.trim() == command))
                    })
        });
        let Some((start, _)) = start else { return };
        let mut queue = vec![start.clone()];
        let mut done = HashSet::new();
        while let Some(name) = queue.pop() {
            if !done.insert(name.clone()) || done.len() > 200 {
                continue;
            }
            let Some(info) = infos.get(&name) else {
                continue;
            };
            let rel = if done.len() == 1 {
                Rel::Itself
            } else {
                Rel::Package
            };
            if let Some(real) = self.ctx.fs.canonical(info) {
                self.add(&real, rel, Some(i), true);
            }
            let module = site.join(name.replace('-', "_"));
            if let Some(real) = self.ctx.fs.canonical(&module) {
                self.add(&real, rel, Some(i), true);
                self.native_modules(&real, i);
            }
            let text = self.ctx.fs.text(info.join("METADATA")).unwrap_or_default();
            for line in text.lines().take_while(|l| !l.is_empty()) {
                if let Some(need) = line.strip_prefix("Requires-Dist: ") {
                    if !need.contains("extra ==") {
                        let end = need
                            .find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)))
                            .unwrap_or(need.len());
                        queue.push(plain(&need[..end]));
                    }
                }
            }
        }
    }

    /// Compiled parts of Python and Node packages link to libraries too.
    fn native_modules(&mut self, dir: &Path, by: usize) {
        let mut stack = vec![(dir.to_path_buf(), 0)];
        let (mut looked, mut added) = (0, 0);
        while let Some((dir, depth)) = stack.pop() {
            for entry in self.ctx.fs.list(&dir) {
                looked += 1;
                if looked > 4000 || added > 150 {
                    return;
                }
                if entry.is_dir && !entry.is_link && depth < 7 {
                    stack.push((entry.path, depth + 1));
                } else if [".so", ".node", ".dylib", ".pyd"]
                    .iter()
                    .any(|e| entry.name.ends_with(e))
                {
                    added += 1;
                    self.add(&entry.path, Rel::Library, Some(by), false);
                }
            }
        }
    }

    /// The package a file belongs to, as a folder.
    fn package_of(&mut self, path: &Path, by: usize, rel: Rel) {
        let parts: Vec<String> = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        let up_to = |n: usize| -> PathBuf { path.components().take(n).collect() };
        let place = |name: &str| parts.iter().position(|p| p == name);
        if let Some(i) = parts.iter().position(|p| p == "node_modules") {
            // The outermost one: that is what was installed.
            let scoped = parts.get(i + 1).is_some_and(|p| p.starts_with('@'));
            let root = up_to(i + if scoped { 3 } else { 2 });
            if self.add(&root, rel, Some(by), true).is_some() {
                self.native_modules(&root, by);
            }
        } else if let Some(i) = place("Cellar").or_else(|| place("Caskroom")) {
            if parts.len() > i + 2 {
                self.add(&up_to(i + 3), rel, Some(by), true);
                self.formula_needs(&up_to(i + 3), by);
            }
        } else if let Some(i) = parts.iter().position(|p| p.ends_with(".app")) {
            self.add(&up_to(i + 1), rel, Some(by), true);
        } else if let Some(i) = parts
            .windows(2)
            .position(|p| p[0].eq_ignore_ascii_case("chocolatey") && p[1] == "lib")
        {
            self.add(&up_to(i + 3), rel, Some(by), true);
        }
        for root in [
            "installs",
            "venvs",
            "tools",
            "toolchains",
            "versions",
            "image",
            "candidates",
            "apps",
            "node-versions",
        ] {
            let Some(i) = place(root) else { continue };
            let managed = parts[..i].iter().any(|p| {
                [
                    "mise", "asdf", ".asdf", "pipx", "uv", ".rustup", ".nvm", ".pyenv", ".rbenv",
                    ".volta", ".sdkman", "scoop", "fnm", ".fnm", ".proto",
                ]
                .contains(&p.as_str())
            });
            if managed && parts.len() > i + 2 {
                let depth = match root {
                    "installs" | "candidates" => 3,
                    "versions" if parts.get(i + 1).is_some_and(|p| p == "node") => 3,
                    _ => 2,
                };
                self.add(&up_to(i + depth), rel, Some(by), true);
            }
        }
    }

    /// What Homebrew installed along with a formula. Covers data and programs
    /// that no header mentions.
    fn formula_needs(&mut self, keg: &Path, by: usize) {
        let Some(receipt) = self
            .ctx
            .fs
            .read(keg.join("INSTALL_RECEIPT.json"))
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return;
        };
        let Some(prefix) = keg.ancestors().nth(3) else {
            return;
        };
        for need in receipt["runtime_dependencies"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(name) = need["full_name"].as_str() else {
                continue;
            };
            let name = name.rsplit('/').next().unwrap_or(name);
            if let Some(real) = self.ctx.fs.canonical(prefix.join("opt").join(name)) {
                self.add(&real, Rel::Helper, Some(by), true);
            }
        }
    }

    /// Programs that a few well-known commands start by themselves.
    fn helpers(&mut self) {
        let name = self.trace.name.trim_end_matches(".exe").to_string();
        let names: &[&str] = match name.as_str() {
            "git" => &["ssh", "gpg"],
            "npm" | "npx" | "pnpm" | "yarn" => &["node", "git"],
            "pip" | "pip3" | "pipx" => &["python3"],
            "cargo" => &["rustc", "cc", "ld"],
            "rustc" => &["cc", "ld"],
            "go" | "make" | "cmake" => &["cc"],
            "yt-dlp" => &["ffmpeg", "deno"],
            "ssh" | "scp" | "sftp" | "rsync" => &["ssh"],
            _ => &[],
        };
        for helper in names {
            if let Some(hit) = find(self.ctx, helper).into_iter().next() {
                if let Some(real) = self.ctx.fs.canonical(&hit) {
                    if let Some(at) = self.add(&real, Rel::Helper, Some(0), false) {
                        self.package_of(&real, at, Rel::Helper);
                    }
                }
            }
        }
        // The part of git that talks to servers is a program of its own.
        if name == "git" {
            let prefix = self.trace.real.parent().and_then(Path::parent);
            if let Some(prefix) = prefix.map(Path::to_path_buf) {
                for core in ["libexec/git-core", "lib/git-core"] {
                    for part in ["git-remote-https", "git-remote-http"] {
                        if let Some(real) = self.ctx.fs.canonical(prefix.join(core).join(part)) {
                            self.add(&real, Rel::Helper, Some(0), false);
                        }
                    }
                }
            }
        }
    }

    fn configs(&mut self) {
        let ctx = self.ctx;
        let name = self
            .trace
            .name
            .trim_end_matches(".exe")
            .trim_end_matches(".cmd")
            .to_lowercase();
        // python3.13 reads what python reads.
        let base = name
            .trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
            .to_string();
        let mut paths: Vec<PathBuf> = Vec::new();
        for n in [&name, &base] {
            if n.is_empty() || n.contains(['/', '\\']) {
                continue;
            }
            for f in [
                format!(".{n}rc"),
                format!(".{n}"),
                format!(".{n}.conf"),
                format!(".{n}.toml"),
                format!(".{n}.yaml"),
                format!(".{n}.yml"),
                format!(".{n}.json"),
            ] {
                paths.push(ctx.home(&f));
            }
            for f in [
                n.clone(),
                format!("{n}.toml"),
                format!("{n}.conf"),
                format!("{n}rc"),
            ] {
                paths.push(ctx.config_dir().join(&f));
                if ctx.os != Os::Windows {
                    paths.push(Path::new("/etc").join(&f));
                }
            }
            // "Claude" is an app, `claude` is a command; the disk doesn't care.
            if ctx.os != Os::Linux && ctx.fs.list(ctx.app_support()).iter().any(|e| e.name == *n) {
                paths.push(ctx.app_support().join(n));
            }
            for prefix in ["/opt/homebrew/etc", "/usr/local/etc"] {
                if self
                    .trace
                    .real
                    .starts_with(Path::new(prefix).parent().unwrap_or(Path::new("/")))
                {
                    paths.push(Path::new(prefix).join(n));
                    paths.push(Path::new(prefix).join(format!("{n}.conf")));
                    paths.push(Path::new(prefix).join(format!("{n}rc")));
                }
            }
        }
        let home: &[&str] = match base.as_str() {
            "git" => &[
                ".gitconfig",
                ".config/git/config",
                ".ssh/config",
                ".gitignore_global",
            ],
            "ssh" | "scp" | "sftp" | "rsync" => &[".ssh/config"],
            "npm" | "npx" | "pnpm" | "yarn" => &[".npmrc", ".yarnrc", ".yarnrc.yml"],
            "pip" | "python" => &[".pip/pip.conf", ".config/pip/pip.conf"],
            "docker" => &[".docker/config.json", ".docker/daemon.json"],
            "kubectl" | "helm" | "k9s" => &[".kube/config"],
            "nvim" | "vim" | "vi" => &[".vimrc", ".vim", ".config/nvim"],
            "gradle" => &[".gradle/gradle.properties", ".gradle/init.gradle"],
            "mvn" => &[".m2/settings.xml"],
            "gpg" => &[".gnupg/gpg.conf", ".gnupg/gpg-agent.conf"],
            "zsh" => &[".zshrc", ".zshenv", ".zprofile", ".zlogin"],
            "bash" => &[".bashrc", ".bash_profile", ".profile", ".inputrc"],
            "fish" => &[".config/fish"],
            "rustc" => &[".cargo/config.toml"],
            "claude" => &[
                ".claude/settings.json",
                ".claude/CLAUDE.md",
                ".claude.json",
                ".claude/skills",
                ".claude/agents",
                ".claude/commands",
                ".claude/plugins",
            ],
            "codex" => &[
                ".codex/config.toml",
                ".codex/hooks.json",
                ".codex/AGENTS.md",
                ".codex/skills",
            ],
            "code" => &[
                "Library/Application Support/Code/User/settings.json",
                ".config/Code/User/settings.json",
                "AppData/Roaming/Code/User/settings.json",
            ],
            _ => &[],
        };
        paths.extend(home.iter().map(|f| ctx.home(f)));
        let system: &[&str] = match base.as_str() {
            "git" => &["/etc/gitconfig"],
            "ssh" => &["/etc/ssh/ssh_config"],
            // On macOS resolv.conf is written anew with every network.
            "curl" | "openssl" | "wget" if ctx.os == Os::Mac => &["/etc/hosts"],
            "curl" | "openssl" | "wget" => {
                &["/etc/ssl/openssl.cnf", "/etc/hosts", "/etc/resolv.conf"]
            }
            _ => &[],
        };
        paths.extend(system.iter().map(PathBuf::from));
        for path in paths {
            let Some(stat) = ctx.fs.stat(&path) else {
                continue;
            };
            // A folder's content counts, but only what looks like a config.
            if let Some(i) = self.add(&path, Rel::Config, Some(0), stat.is_dir) {
                self.trace.nodes[i].rel = self.trace.nodes[i].rel.min(Rel::Config);
            }
        }
        if let Some((top, git_dir)) = project::repository(ctx, &ctx.cwd).filter(|_| ctx.live) {
            if base == "git" {
                self.add(&git_dir.join("config"), Rel::Config, Some(0), false);
            }
            let files: &[&str] = match base.as_str() {
                "npm" | "npx" | "node" | "pnpm" | "yarn" | "bun" => &[
                    "package.json",
                    "package-lock.json",
                    "pnpm-lock.yaml",
                    "yarn.lock",
                    "bun.lock",
                    ".npmrc",
                    ".nvmrc",
                    ".node-version",
                ],
                "cargo" | "rustc" => &[
                    "Cargo.toml",
                    "Cargo.lock",
                    "rust-toolchain.toml",
                    "rust-toolchain",
                    "build.rs",
                    ".cargo/config.toml",
                ],
                "python" | "pip" | "uv" | "poetry" | "pytest" => &[
                    "pyproject.toml",
                    "uv.lock",
                    "poetry.lock",
                    "requirements.txt",
                    ".python-version",
                    "setup.py",
                ],
                "go" => &["go.mod", "go.sum"],
                "make" => &["Makefile"],
                "cmake" => &["CMakeLists.txt"],
                "docker" => &[
                    "Dockerfile",
                    "compose.yml",
                    "compose.yaml",
                    "docker-compose.yml",
                ],
                "bundle" | "ruby" | "rake" => &["Gemfile", "Gemfile.lock"],
                _ => &[],
            };
            for file in files {
                let path = top.join(file);
                if ctx.fs.exists(&path) {
                    self.add(&path, Rel::Project, Some(0), false);
                }
            }
        }
    }

    fn label(&self, path: &Path) -> String {
        label(path)
    }
}

/// The folder `xcrun` picks: Xcode's, or the Command Line Tools'.
/// `path = "C:\Users\me\scoop\apps\ripgrep\current\rg.exe"`
fn shim_target(text: &str) -> Option<PathBuf> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == "path").then(|| PathBuf::from(value.trim().trim_matches('"')))
    })
}

/// The program of the same name in one of Chocolatey's packages, the package of
/// that name first.
fn chocolatey_target(ctx: &Ctx, root: &Path, shim: &Path) -> Option<PathBuf> {
    let file = shim.file_name()?;
    let stem = shim.file_stem()?;
    let mut packages = ctx.fs.dirs(root.join("lib"));
    packages.sort_by_key(|p| !stem.eq_ignore_ascii_case(&p.name));
    packages.into_iter().find_map(|package| {
        let tools = package.path.join("tools");
        let mut folders = vec![tools.clone(), package.path];
        for dir in ctx.fs.dirs(&tools) {
            folders.push(dir.path.join("bin"));
            folders.push(dir.path);
        }
        folders
            .into_iter()
            .map(|dir| dir.join(file))
            .find(|p| ctx.fs.exists(p))
    })
}

fn tools_folder(ctx: &Ctx) -> PathBuf {
    if let Some(dir) = ctx.var_dir("DEVELOPER_DIR") {
        return dir;
    }
    if let Some(dir) = ctx.fs.canonical("/var/db/xcode_select_link") {
        return dir;
    }
    let xcode = Path::new("/Applications/Xcode.app/Contents/Developer");
    if ctx.fs.exists(xcode) {
        return xcode.to_path_buf();
    }
    "/Library/Developer/CommandLineTools".into()
}

/// The Java that `/usr/bin/java` starts: `JAVA_HOME`, or the newest installed.
fn java_home(ctx: &Ctx) -> Option<PathBuf> {
    if let Some(home) = ctx.var_dir("JAVA_HOME") {
        return Some(home);
    }
    let mut best: Option<(String, PathBuf)> = None;
    for dir in [
        PathBuf::from("/Library/Java/JavaVirtualMachines"),
        ctx.home("Library/Java/JavaVirtualMachines"),
    ] {
        for entry in ctx.fs.list(&dir) {
            let home = entry.path.join("Contents/Home");
            let Some(release) = ctx.fs.text(home.join("release")) else {
                continue;
            };
            let version = release
                .lines()
                .find_map(|l| l.strip_prefix("JAVA_VERSION="))
                .unwrap_or("")
                .trim_matches('"')
                .to_string();
            // 1.8 is Java 8.
            let version = version.strip_prefix("1.").unwrap_or(&version).to_string();
            if best
                .as_ref()
                .is_none_or(|(b, _)| newer(&version, b).is_gt())
            {
                best = Some((version, home));
            }
        }
    }
    best.map(|(_, home)| home)
}

enum Hit {
    File(PathBuf),
    System,
    Missing,
}

fn plain(name: &str) -> String {
    name.to_lowercase().replace(['_', '.'], "-")
}

/// `x265` for `/opt/homebrew/Cellar/x265/4.2/lib/libx265.216.dylib`, else the
/// file's name.
pub fn label(path: &Path) -> String {
    let parts: Vec<_> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    if let Some(i) = parts.iter().position(|p| p == "Cellar" || p == "Caskroom") {
        if let Some(name) = parts.get(i + 1) {
            return name.to_string();
        }
    }
    parts.last().map(ToString::to_string).unwrap_or_default()
}

/// Where the ELF loader looks after the paths in the file.
fn ld_folders(ctx: &Ctx) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if ctx.os != Os::Linux {
        return dirs;
    }
    for dir in ctx.var("LD_LIBRARY_PATH").unwrap_or("").split(':') {
        if dir.starts_with('/') {
            dirs.push(dir.into());
        }
    }
    let mut files = vec![PathBuf::from("/etc/ld.so.conf")];
    let mut read = 0;
    while let Some(file) = files.pop() {
        read += 1;
        if read > 100 {
            break;
        }
        for line in ctx.fs.text(&file).unwrap_or_default().lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if let Some(pattern) = line.strip_prefix("include ") {
                let pattern = Path::new(pattern.trim());
                if let Some(dir) = pattern.parent() {
                    let conf = ctx.fs.list(dir).into_iter();
                    files.extend(conf.filter(|e| e.name.ends_with(".conf")).map(|e| e.path));
                }
            } else if line.starts_with('/') {
                dirs.push(line.into());
            }
        }
    }
    // Alpine keeps its list here.
    for entry in ctx.fs.list("/etc") {
        if entry.name.starts_with("ld-musl-") && entry.name.ends_with(".path") {
            let text = ctx.fs.text(&entry.path).unwrap_or_default();
            dirs.extend(
                text.split([':', '\n'])
                    .filter(|d| d.starts_with('/'))
                    .map(PathBuf::from),
            );
        }
    }
    for dir in ["/lib64", "/usr/lib64", "/lib", "/usr/lib", "/usr/local/lib"] {
        dirs.push(dir.into());
        for triple in [
            "x86_64-linux-gnu",
            "aarch64-linux-gnu",
            "arm-linux-gnueabihf",
            "i386-linux-gnu",
        ] {
            let path = Path::new(dir).join(triple);
            if ctx.fs.exists(&path) {
                dirs.push(path);
            }
        }
    }
    dirs
}

/// A change that could have reached the command.
pub struct Touch {
    pub event: Event,
    pub rel: Rel,
    /// "a library it loads, through libavcodec"
    pub how: String,
}

pub struct Answer {
    /// Most direct first.
    pub touches: Vec<Touch>,
    pub checked: String,
}

/// Which changes touch the command, and files nobody has a record for.
pub fn answer(ctx: &Ctx, trace: &Trace, events: Vec<Event>) -> Answer {
    let mut touches: Vec<Touch> = Vec::new();
    let owned = system_files(ctx, trace, &events);
    let mut explained: HashSet<usize> = HashSet::new();
    for (e, mut event) in events.into_iter().enumerate() {
        // The trace follows links, so /var/x has to become /private/var/x.
        let real: Vec<PathBuf> = event
            .paths
            .iter()
            .filter_map(|p| ctx.fs.canonical(p).filter(|real| real != p))
            .collect();
        event.paths.extend(real);
        let mut best: Option<usize> = None;
        for (i, node) in trace.nodes.iter().enumerate() {
            // A tool in ~/.cargo is not a config of cargo.
            if node.rel == Rel::Config && !configures(event.kind) {
                continue;
            }
            let hit = event.paths.iter().any(|own| {
                node.path.starts_with(own) || (node.folder && own.starts_with(&node.path))
            }) || owned
                .get(&e)
                .is_some_and(|files| files.contains(&unified(&node.path)));
            if hit {
                explained.insert(i);
                if best.is_none_or(|b| node.rel < trace.nodes[b].rel) {
                    best = Some(i);
                }
            }
        }
        let same_name = event.kind == Kind::Shadow
            && (event.name == trace.name || event.id.split(" in ").next() == Some(&trace.name));
        let (rel, how) = if same_name {
            (Rel::Itself, "the command itself".into())
        } else if let Some(i) = best {
            let loaded = event.kind == Kind::Agent && event.act != Act::Edited
                || event.kind == Kind::Extension;
            let how = if loaded && trace.nodes[i].rel == Rel::Config {
                "it loads this".into()
            } else {
                how(trace, i)
            };
            (trace.nodes[i].rel, how)
        } else if event.kind == Kind::Agent || event.src == "project" {
            continue;
        } else if matches!(
            event.kind,
            Kind::Os | Kind::Kernel | Kind::Path | Kind::Shell | Kind::Driver
        ) {
            (Rel::Everything, "affects every command".into())
        } else {
            continue;
        };
        touches.push(Touch { event, rel, how });
    }
    for (i, node) in trace.nodes.iter().enumerate() {
        if explained.contains(&i)
            || covered(trace, i, &explained)
            || ctx.os == Os::Windows && starts_explained(trace, i, &explained)
        {
            continue;
        }
        touches.extend(unrecorded(ctx, trace, i, node));
    }
    if let Some((top, git_dir)) = &trace.checkout {
        if let Some(pull) = pulled(ctx, top, git_dir) {
            // The date of the file says the same, less precisely.
            touches.retain(|t| !(t.rel == Rel::Itself && t.event.sure == Sure::File));
            touches.push(pull);
        }
    }
    touches.sort_by_key(|t| (t.rel, -t.event.at));
    Answer {
        checked: checked(ctx, trace),
        touches,
    }
}

fn configures(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Config
            | Kind::Shell
            | Kind::Agent
            | Kind::Extension
            | Kind::Network
            | Kind::Path
            | Kind::Project
    )
}

/// The repository the command runs from moved to another commit.
fn pulled(ctx: &Ctx, top: &Path, git_dir: &Path) -> Option<Touch> {
    let (at, from, to) = project::head_moved(ctx, git_dir)?;
    let name = top.file_name()?.to_string_lossy().into_owned();
    let short = |id: &str| id.get(..7).unwrap_or(id).to_string();
    let event = Event::new("git", Kind::Command, Act::Updated, name, at)
        .versions(Some(short(&from)), Some(short(&to)))
        .note("the repository it runs from")
        .why(format!("the reflog of {}", ctx.short(top)));
    Some(Touch {
        event,
        rel: Rel::Itself,
        how: "the command itself".into(),
    })
}

/// Inside a folder that a change already accounts for.
fn covered(trace: &Trace, i: usize, explained: &HashSet<usize>) -> bool {
    explained.iter().any(|e| {
        let other = &trace.nodes[*e];
        other.folder && trace.nodes[i].path.starts_with(&other.path)
    })
}

/// A Windows shim (`rg.exe`, `npm.cmd`) came with the program it starts.
fn starts_explained(trace: &Trace, i: usize, explained: &HashSet<usize>) -> bool {
    trace.nodes[i].rel == Rel::Itself
        && explained.iter().any(|e| {
            let mut at = Some(*e);
            while let Some(n) = at.filter(|n| trace.nodes[*n].rel == Rel::Itself) {
                if trace.nodes[n].by == Some(i) {
                    return true;
                }
                at = trace.nodes[n].by;
            }
            false
        })
}

/// A file of the command that is newer than the window's start although no
/// package manager says so: `make install`, a manual copy, an agent.
fn unrecorded(ctx: &Ctx, trace: &Trace, i: usize, node: &Node) -> Vec<Touch> {
    // Claude Code writes its state here all day; MCP servers in it are read
    // one by one elsewhere.
    if node.path.ends_with(".claude.json") {
        return Vec::new();
    }
    let mut files: Vec<(PathBuf, i64)> = Vec::new();
    if node.folder {
        if node.rel == Rel::Config {
            newer_configs(ctx, &node.path, 0, &mut files);
        }
    } else if let Some(stat) = ctx.fs.stat(&node.path) {
        let at = if node.rel >= Rel::Config {
            stat.written
        } else {
            stat.arrived
        };
        if ctx.in_window(at) {
            files.push((node.path.clone(), at));
        }
    }
    files
        .into_iter()
        .map(|(path, at)| {
            let config = node.rel >= Rel::Config;
            let name = if config {
                ctx.short(&path)
            } else if i == 0 {
                trace.name.clone()
            } else {
                label(&path)
            };
            let kind = if config { Kind::Config } else { Kind::Command };
            let sure = if config { Sure::Exact } else { Sure::File };
            let mut event = Event::new("file", kind, Act::Edited, name, at)
                .sure(sure)
                .why(format!("date of {}", ctx.short(&path)))
                .path(&path);
            if !config {
                event
                    .notes
                    .push("no package manager has a record of it".into());
            }
            Touch {
                event,
                rel: node.rel,
                how: how(trace, i),
            }
        })
        .collect()
}

fn newer_configs(ctx: &Ctx, dir: &Path, depth: usize, files: &mut Vec<(PathBuf, i64)>) {
    let list = ctx.fs.list(dir);
    // A checkout of somebody's repository is data.
    if list.iter().any(|e| e.name == ".git") {
        return;
    }
    for entry in list.into_iter().take(400) {
        if files.len() >= 20 {
            return;
        }
        // Inside a program's own folder these are its records.
        if entry.name.starts_with('.') {
            continue;
        }
        if entry.is_dir {
            if depth < 2 && !entry.name.starts_with('.') && !configs::stateful(&entry.name) {
                newer_configs(ctx, &entry.path, depth + 1, files);
            }
        } else if configs::config_name(&entry.name) {
            if let Some(stat) = ctx
                .fs
                .stat(&entry.path)
                .filter(|s| ctx.in_window(s.written))
            {
                files.push((entry.path, stat.written));
            }
        }
    }
}

/// "a library it loads, through libavcodec"
fn how(trace: &Trace, i: usize) -> String {
    let node = &trace.nodes[i];
    let mut chain: Vec<String> = Vec::new();
    let mut at = node.by;
    let own = label(&node.path);
    while let Some(i) = at {
        let step = &trace.nodes[i];
        let name = label(&step.path);
        if i != 0 && name != own && chain.last() != Some(&name) {
            chain.push(name);
        }
        at = step.by;
    }
    chain.retain(|c| *c != label(&trace.real));
    // The one next to the command says the most.
    let through = chain
        .last()
        .map(|c| format!(", through {c}"))
        .unwrap_or_default();
    match node.rel {
        Rel::Itself => "the command itself".into(),
        Rel::Interpreter => "runs it".into(),
        Rel::Library => format!("a library it loads{through}"),
        Rel::Package => "a package it imports".into(),
        Rel::Helper => "used by it".into(),
        Rel::Config => "its config".into(),
        Rel::Project => "in this project".into(),
        Rel::Everything => "affects every command".into(),
    }
}

fn checked(ctx: &Ctx, trace: &Trace) -> String {
    let count = |rel: Rel, folder: bool| {
        trace
            .nodes
            .iter()
            .filter(|n| n.rel == rel && n.folder == folder)
            .count()
    };
    let mut parts = Vec::new();
    let mut say = |n: usize, one: &str, many: &str| {
        if n > 0 {
            parts.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    };
    say(count(Rel::Library, false), "library", "libraries");
    say(
        count(Rel::Interpreter, false),
        "interpreter",
        "interpreters",
    );
    say(
        count(Rel::Package, true),
        "package folder",
        "package folders",
    );
    say(
        count(Rel::Helper, false) + count(Rel::Helper, true),
        "helper",
        "helpers",
    );
    say(
        count(Rel::Config, false) + count(Rel::Config, true),
        "config",
        "configs",
    );
    say(ctx.path.len(), "PATH folder", "PATH folders");
    parts.join(", ")
}

/// `/lib/x` and `/usr/lib/x` are the same file on merged systems, and package
/// lists still use both.
fn unified(path: &Path) -> PathBuf {
    path.strip_prefix("/usr")
        .map(|rest| Path::new("/").join(rest))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Linux packages don't own a folder but a list of files.
fn system_files(ctx: &Ctx, trace: &Trace, events: &[Event]) -> HashMap<usize, HashSet<PathBuf>> {
    let mut owned: HashMap<usize, HashSet<PathBuf>> = HashMap::new();
    if ctx.os != Os::Linux {
        return owned;
    }
    let wanted: HashSet<PathBuf> = trace.nodes.iter().map(|n| unified(&n.path)).collect();
    let keep = |files: &mut dyn Iterator<Item = PathBuf>| -> HashSet<PathBuf> {
        files
            .flat_map(|f| {
                // The list has the link, the trace has where it leads.
                let real = ctx.fs.canonical(&f).map(|r| unified(&r));
                [Some(unified(&f)), real]
            })
            .flatten()
            .filter(|f| wanted.contains(f))
            .collect()
    };
    let mut apk: Option<HashMap<String, Vec<PathBuf>>> = None;
    for (i, event) in events.iter().enumerate() {
        if event.act == Act::Removed {
            continue;
        }
        let files: Vec<PathBuf> = match event.src {
            "apt" => {
                let info = Path::new("/var/lib/dpkg/info");
                let plain = event.id.split(':').next().unwrap_or(&event.id);
                [event.id.as_str(), plain]
                    .iter()
                    .find_map(|n| ctx.fs.text(info.join(format!("{n}.list"))))
                    .map(|t| t.lines().map(PathBuf::from).collect())
                    .unwrap_or_default()
            }
            "pacman" => {
                let version = event.to.as_deref().unwrap_or("");
                let list = format!("/var/lib/pacman/local/{}-{version}/files", event.name);
                ctx.fs
                    .text(list)
                    .map(|t| {
                        t.lines()
                            .skip(1)
                            .take_while(|l| !l.is_empty())
                            .map(|l| Path::new("/").join(l))
                            .collect()
                    })
                    .unwrap_or_default()
            }
            "apk" => apk
                .get_or_insert_with(|| apk_files(ctx))
                .remove(&event.name)
                .unwrap_or_default(),
            _ => continue,
        };
        // Folders and docs can't matter, and following links costs time.
        let mut files = files.into_iter().filter(|f| {
            let t = f.to_string_lossy();
            !t.starts_with("/usr/share/doc")
                && !t.starts_with("/usr/share/man")
                && !t.ends_with('/')
        });
        let hits = keep(&mut files);
        if !hits.is_empty() {
            owned.insert(i, hits);
        }
    }
    rpm_files(ctx, trace, events, &mut owned);
    owned
}

/// rpm can say who owns a file; one question for all of them.
fn rpm_files(
    ctx: &Ctx,
    trace: &Trace,
    events: &[Event],
    owned: &mut HashMap<usize, HashSet<PathBuf>>,
) {
    if !events.iter().any(|e| e.src == "rpm") {
        return;
    }
    let mut paths: Vec<String> = Vec::new();
    for node in trace
        .nodes
        .iter()
        .filter(|n| !n.folder && n.rel < Rel::Config)
        .take(400)
    {
        paths.push(node.path.display().to_string());
    }
    // One line per file, in order; files nobody owns print a sentence.
    for path in paths.chunks(100) {
        let mut args = vec!["-qf", "--qf", "%{NAME}.%{ARCH}\n"];
        args.extend(path.iter().map(String::as_str));
        let Some(text) = ctx.run_anyway("rpm", &args, Duration::from_secs(3)) else {
            continue;
        };
        for (file, owner) in path.iter().zip(text.lines()) {
            for (i, event) in events.iter().enumerate() {
                if event.src == "rpm" && event.id.split(' ').next() == Some(owner) {
                    owned.entry(i).or_default().insert(unified(Path::new(file)));
                }
            }
        }
    }
}

/// `F:usr/lib` then `R:libx265.so.199`, per package.
fn apk_files(ctx: &Ctx) -> HashMap<String, Vec<PathBuf>> {
    let mut all = HashMap::new();
    let Some(db) = ["/lib/apk/db/installed", "/usr/lib/apk/db/installed"]
        .iter()
        .find_map(|p| ctx.fs.text(p))
    else {
        return all;
    };
    for package in db.split("\n\n") {
        let (mut name, mut dir) = ("", "");
        let mut files = Vec::new();
        for line in package.lines() {
            match line.split_once(':') {
                Some(("P", v)) => name = v,
                Some(("F", v)) => dir = v,
                Some(("R", v)) => files.push(Path::new("/").join(dir).join(v)),
                _ => {}
            }
        }
        all.insert(name.to_string(), files);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoop_shims() {
        let text =
            "path = \"C:\\Users\\me\\scoop\\apps\\ripgrep\\current\\rg.exe\"\r\nargs = -n\r\n";
        assert_eq!(
            shim_target(text),
            Some(PathBuf::from(
                r"C:\Users\me\scoop\apps\ripgrep\current\rg.exe"
            ))
        );
        assert_eq!(shim_target("args = x"), None);
    }
}

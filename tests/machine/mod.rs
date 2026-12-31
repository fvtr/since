//! A made-up computer in a temporary folder. The tests change one thing on it
//! and look at what `since` says; `examples/demo.rs` draws the pictures for the
//! README from the same machine. Nothing here comes from a real one.

#![allow(dead_code)]

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};
use since::links::make::{elf, macho};

/// Thursday, December 17, 2026, 16:20 UTC.
pub const NOW: i64 = 1_797_524_400;
pub const HOUR: i64 = 3600;
pub const DAY: i64 = 86_400;
/// Long before any window the tests ask about.
pub const OLD: i64 = NOW - 90 * DAY;

static COUNT: AtomicUsize = AtomicUsize::new(0);

pub struct Machine {
    pub root: PathBuf,
    state: PathBuf,
    pub os: &'static str,
    pub home: String,
    pub path: String,
    pub now: i64,
    pub env: Vec<(String, String)>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.root.parent().expect("has a parent"));
    }
}

pub struct Answer {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Machine {
    fn new(os: &'static str, home: &str, path: &str) -> Machine {
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("since-machine-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("root");
        fs::create_dir_all(&root).expect("temp folder");
        Machine {
            state: base.join("state"),
            root,
            os,
            home: home.into(),
            path: path.replace("~", home),
            now: NOW,
            env: Vec::new(),
        }
    }

    /// Another view of the same machine, for a different clock. Must be
    /// forgotten, not dropped: the folder is shared.
    pub fn same(&self) -> Machine {
        Machine {
            root: self.root.clone(),
            state: self.state.clone(),
            os: self.os,
            home: self.home.clone(),
            path: self.path.clone(),
            now: self.now,
            env: self.env.clone(),
        }
    }

    /// Runs as if it were `now`, and remembers.
    pub fn earlier_run(&self, now: i64) -> &Machine {
        let mut early = std::mem::ManuallyDrop::new(self.same());
        early.now = now;
        let answer = early.since(&["yesterday"]);
        assert_eq!(answer.code, 0, "{}", answer.err);
        self
    }

    /// The place of a path of the machine on the real disk. `~/` is its home.
    pub fn real(&self, path: &str) -> PathBuf {
        let path = path.replacen('~', &self.home, usize::from(path.starts_with('~')));
        self.root.join(path.trim_start_matches('/'))
    }

    pub fn write(&self, path: &str, bytes: impl AsRef<[u8]>, at: i64) -> &Machine {
        let real = self.real(path);
        fs::create_dir_all(real.parent().expect("has a parent")).expect("folder");
        fs::write(&real, bytes).expect("write");
        dated(&real, at);
        self
    }

    pub fn program(&self, path: &str, bytes: impl AsRef<[u8]>, at: i64) -> &Machine {
        self.write(path, bytes, at);
        let real = self.real(path);
        fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).expect("chmod");
        dated(&real, at);
        self
    }

    pub fn link(&self, path: &str, target: &str, at: i64) -> &Machine {
        let real = self.real(path);
        fs::create_dir_all(real.parent().expect("has a parent")).expect("folder");
        let _ = fs::remove_file(&real);
        symlink(
            target.replacen('~', &self.home, usize::from(target.starts_with('~'))),
            &real,
        )
        .expect("link");
        dated(&real, at);
        self
    }

    pub fn append(&self, path: &str, text: &str, at: i64) -> &Machine {
        let old = fs::read_to_string(self.real(path)).unwrap_or_default();
        self.write(path, old + text, at)
    }

    pub fn remove(&self, path: &str) -> &Machine {
        let real = self.real(path);
        if real.is_dir() && !real.is_symlink() {
            fs::remove_dir_all(real).expect("remove");
        } else {
            fs::remove_file(real).expect("remove");
        }
        self
    }

    pub fn state_files(&self) -> Vec<PathBuf> {
        files(&self.state)
    }

    pub fn files(&self) -> Vec<PathBuf> {
        files(&self.root)
    }

    /// Every file written again, with the same content.
    pub fn touch_all(&self, at: i64) -> &Machine {
        for file in self.files() {
            dated(&file, at);
        }
        self
    }

    /// Folders get the date of the newest thing in them, like on a real disk
    /// where nothing was touched since.
    pub fn settle(&self) -> &Machine {
        fn walk(dir: &Path) -> i64 {
            let mut newest = OLD;
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let meta = path.symlink_metadata().expect("stat");
                let at = if meta.is_dir() {
                    walk(&path)
                } else {
                    std::os::unix::fs::MetadataExt::mtime(&meta)
                };
                newest = newest.max(at);
            }
            dated(dir, newest);
            newest
        }
        walk(&self.root);
        self
    }

    pub fn since(&self, args: &[&str]) -> Answer {
        self.since_with(args, &[])
    }

    pub fn since_with(&self, args: &[&str], env: &[(&str, &str)]) -> Answer {
        self.settle();
        let program = option_env!("CARGO_BIN_EXE_since")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("SINCE_BIN").map(PathBuf::from))
            .expect("set SINCE_BIN to the since program");
        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .env("SINCE_ROOT", &self.root)
            .env("SINCE_STATE", &self.state)
            .env("SINCE_OS", self.os)
            .env("SINCE_NOW", self.now.to_string())
            .env("HOME", &self.home)
            .env("PATH", &self.path)
            .env("SHELL", "/bin/zsh")
            .env("TERM_PROGRAM", "demo")
            .env("LANG", "en_US.UTF-8")
            .env("TZ", "UTC")
            .env("COLUMNS", "80");
        for (k, v) in &self.env {
            command.env(k, v);
        }
        for (k, v) in env {
            command.env(k, v);
        }
        let out = command.output().expect("since starts");
        Answer {
            code: out.status.code().unwrap_or(-1),
            out: String::from_utf8(out.stdout).expect("text"),
            err: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    pub fn json(&self, args: &[&str]) -> Value {
        let mut all = args.to_vec();
        all.push("--json");
        let answer = self.since(&all);
        assert_eq!(answer.code, 0, "{}", answer.err);
        serde_json::from_str(&answer.out).expect("valid JSON")
    }

    /// "source name from -> to" for every change, sorted.
    pub fn changes(&self, args: &[&str]) -> Vec<String> {
        let mut args = args.to_vec();
        if !args.contains(&"--no-save") {
            args.push("--no-save");
        }
        let json = self.json(&args);
        let mut all: Vec<String> = json["changes"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|c| {
                let word = |k: &str| c[k].as_str().unwrap_or("?").to_string();
                format!(
                    "{} {} {} -> {}",
                    word("source"),
                    word("name"),
                    word("from"),
                    word("to")
                )
            })
            .collect();
        all.sort();
        all
    }

    // Homebrew.

    pub fn brew(&self, name: &str, version: &str, at: i64, asked: bool, libs: &[&str]) -> &Machine {
        let keg = format!("/opt/homebrew/Cellar/{name}/{version}");
        let needs: Vec<Value> = libs
            .iter()
            .filter_map(|l| l.strip_prefix("/opt/homebrew/opt/")?.split('/').next())
            .map(|n| json!({"full_name": n, "version": "1"}))
            .collect();
        let receipt = json!({
            "homebrew_version": "5.0.0", "installed_as_dependency": !asked,
            "installed_on_request": asked, "time": at, "runtime_dependencies": needs,
            "source": {"tap": "homebrew/core", "versions": {"stable": version}},
        });
        self.write(
            &format!("{keg}/INSTALL_RECEIPT.json"),
            receipt.to_string(),
            at,
        );
        self.link(
            &format!("/opt/homebrew/opt/{name}"),
            &format!("../Cellar/{name}/{version}"),
            at,
        )
    }

    pub fn brew_library(&self, name: &str, version: &str, at: i64, libs: &[&str]) -> &Machine {
        self.brew(name, version, at, false, libs);
        self.write(
            &format!("/opt/homebrew/Cellar/{name}/{version}/lib/lib{name}.dylib"),
            macho(libs, &[]),
            at,
        )
    }

    pub fn brew_program(&self, name: &str, version: &str, at: i64, libs: &[&str]) -> &Machine {
        self.brew(name, version, at, true, libs);
        self.program(
            &format!("/opt/homebrew/Cellar/{name}/{version}/bin/{name}"),
            macho(libs, &[]),
            at,
        );
        self.link(
            &format!("/opt/homebrew/bin/{name}"),
            &format!("../Cellar/{name}/{version}/bin/{name}"),
            at,
        )
    }

    /// What `brew cleanup` removes.
    pub fn brew_remove(&self, name: &str, version: &str) -> &Machine {
        self.remove(&format!("/opt/homebrew/Cellar/{name}/{version}"))
    }

    pub fn cask(&self, name: &str, version: &str, at: i64) -> &Machine {
        self.write(
            &format!("/opt/homebrew/Caskroom/{name}/.metadata/INSTALL_RECEIPT.json"),
            json!({"time": at, "source": {"version": version}, "uninstall_artifacts": [{"app": [format!("{}.app", capital(name))]}]}).to_string(),
            at,
        );
        self.write(
            &format!("/opt/homebrew/Caskroom/{name}/{version}/{name}.txt"),
            "",
            at,
        )
    }

    pub fn app(&self, name: &str, version: &str, at: i64) -> &Machine {
        let base = format!("/Applications/{name}.app/Contents");
        let id = name.to_lowercase().replace(' ', "-");
        self.write(
            &format!("{base}/Info.plist"),
            plist(&[
                ("CFBundleIdentifier", &format!("org.example.{id}")),
                ("CFBundleName", name),
                ("CFBundleShortVersionString", version),
            ]),
            at,
        );
        self.write(&format!("{base}/PkgInfo"), "APPL????", at);
        self.program(&format!("{base}/MacOS/{name}"), macho(&[], &[]), at)
    }

    pub fn npm(&self, name: &str, version: &str, at: i64) -> &Machine {
        let root = if self.os == "mac" {
            "/opt/homebrew/lib"
        } else {
            "/usr/local/lib"
        };
        let dir = format!("{root}/node_modules/{name}");
        let short = name.rsplit('/').next().expect("a name");
        self.write(
            &format!("{dir}/package.json"),
            json!({"name": name, "version": version, "bin": {short: "cli.js"}}).to_string(),
            at,
        );
        self.program(&format!("{dir}/cli.js"), "#!/usr/bin/env node\n", at);
        self.link(
            &format!("{}/bin/{short}", root.trim_end_matches("/lib")),
            &format!("../lib/node_modules/{name}/cli.js"),
            at,
        )
    }

    pub fn python_package(&self, site: &str, name: &str, version: &str, at: i64) -> &Machine {
        let info = format!("{site}/{name}-{version}.dist-info");
        self.write(&format!("{site}/{name}/__init__.py"), "", at);
        self.write(
            &format!("{info}/METADATA"),
            format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n"),
            at,
        );
        self.write(&format!("{info}/INSTALLER"), "pip\n", at);
        self.write(
            &format!("{info}/RECORD"),
            format!("{name}/__init__.py,,\n"),
            at,
        )
    }

    /// The history of installers of macOS: name, version, date, process.
    pub fn install_history(&self, entries: &[(&str, &str, i64, &str)]) -> &Machine {
        let mut text = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><array>\n",
        );
        for (name, version, at, process) in entries {
            text.push_str(&format!(
                "<dict><key>date</key><date>{}</date><key>displayName</key><string>{name}</string><key>displayVersion</key><string>{version}</string><key>packageIdentifiers</key><array><string>org.example.{}</string></array><key>processName</key><string>{process}</string></dict>\n",
                utc(*at),
                name.replace(' ', "")
            ));
        }
        text.push_str("</array></plist>\n");
        self.write("/Library/Receipts/InstallHistory.plist", text, OLD)
    }

    pub fn launch_agent(&self, label: &str, program: &str, at: i64) -> &Machine {
        self.write(
            &format!("~/Library/LaunchAgents/{label}.plist"),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>Label</key><string>{label}</string><key>ProgramArguments</key><array><string>{program}</string></array><key>RunAtLoad</key><true/></dict></plist>\n"),
            at,
        )
    }

    pub fn extension(&self, id: &str, version: &str, at: i64) -> &Machine {
        let dir = format!("~/.vscode/extensions/{id}-{version}");
        self.write(&format!("{dir}/package.json"), "{}", at);
        let file = self.real("~/.vscode/extensions/extensions.json");
        let mut list: Vec<Value> = fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        list.retain(|e| e["identifier"]["id"] != id);
        list.push(json!({
            "identifier": {"id": id}, "version": version,
            "relativeLocation": format!("{id}-{version}"),
            "metadata": {"installedTimestamp": at * 1000},
        }));
        self.write(
            "~/.vscode/extensions/extensions.json",
            json!(list).to_string(),
            at,
        )
    }

    // Debian.

    pub fn deb(&self, name: &str, version: &str, files: &[&str]) -> &Machine {
        let status = fs::read_to_string(self.real("/var/lib/dpkg/status")).unwrap_or_default();
        let mut blocks: Vec<String> = status
            .split("\n\n")
            .filter(|b| !b.trim().is_empty() && !b.starts_with(&format!("Package: {name}\n")))
            .map(str::to_string)
            .collect();
        blocks.push(format!(
            "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}"
        ));
        self.write("/var/lib/dpkg/status", blocks.join("\n\n") + "\n", OLD);
        self.write(
            &format!("/var/lib/dpkg/info/{name}.list"),
            files.join("\n") + "\n",
            OLD,
        )
    }

    pub fn deb_upgrade(
        &self,
        name: &str,
        from: &str,
        to: &str,
        at: i64,
        files: &[&str],
    ) -> &Machine {
        self.deb(name, to, files);
        let stamp = utc(at).replace('T', " ").replace('Z', "");
        let verb = if from == "<none>" {
            "install"
        } else {
            "upgrade"
        };
        self.append(
            "/var/log/dpkg.log",
            &format!("{stamp} startup archives unpack\n{stamp} {verb} {name}:amd64 {from} {to}\n{stamp} status half-configured {name}:amd64 {to}\n{stamp} status installed {name}:amd64 {to}\n"),
            at,
        )
    }
}

fn capital(name: &str) -> String {
    let (first, rest) = name.split_at(1);
    first.to_uppercase() + rest
}

/// Every plain file below, in a stable order.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found.sort();
    found
}

pub fn plist(pairs: &[(&str, &str)]) -> String {
    let body: String = pairs
        .iter()
        .map(|(k, v)| format!("<key>{k}</key><string>{v}</string>"))
        .collect();
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>{body}</dict></plist>\n")
}

pub fn utc(at: i64) -> String {
    jiff::Timestamp::from_second(at)
        .expect("a date")
        .to_string()
}

/// Sets the date of a file, a folder or a link itself.
fn dated(path: &Path, at: i64) {
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("no zero byte");
    // SAFETY: an all-zero timespec is valid.
    let mut time: libc::timespec = unsafe { std::mem::zeroed() };
    time.tv_sec = at as libc::time_t;
    let times = [time, time];
    // SAFETY: a valid C string and an array of two times, as the call wants.
    let done = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            name.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    assert_eq!(done, 0, "utimensat {}", path.display());
}

const LIB: &str = "/usr/lib/libSystem.B.dylib";

pub fn dylib(name: &str) -> String {
    format!("/opt/homebrew/opt/{name}/lib/lib{name}.dylib")
}

const LIBRARIES: &[(&str, &str)] = &[
    ("dav1d", "1.5.2"),
    ("harfbuzz", "12.2.0"),
    ("libvpx", "1.15.2"),
    ("openssl@3", "3.6.0"),
    ("sqlite", "3.51.1"),
    ("x264", "r3222"),
    ("x265", "4.1"),
    ("zstd", "1.5.7"),
];

/// A Mac of somebody who writes software, untouched for three months.
pub fn mac() -> Machine {
    mac_of("/Users/sam")
}

pub fn mac_of(home: &str) -> Machine {
    let m = Machine::new(
        "mac",
        home,
        "/opt/homebrew/bin:/usr/local/bin:~/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
    );
    for (name, version) in LIBRARIES {
        m.brew_library(name, version, OLD, &[LIB]);
    }
    let libs: Vec<String> = ["x264", "x265", "openssl@3"].map(dylib).to_vec();
    let mut libs: Vec<&str> = libs.iter().map(String::as_str).collect();
    libs.push(LIB);
    m.brew_program("ffmpeg", "8.0", OLD, &libs);
    m.brew_program("node", "26.3.0", OLD, &[&dylib("sqlite"), LIB]);
    m.brew_program("jq", "1.8.1", OLD, &[LIB]);
    m.cask("ghostty", "1.4.0", OLD);
    m.app("Ghostty", "1.4.0", OLD);
    m.app("Paper Notes", "3.2", OLD);
    m.npm("npm", "11.6.0", OLD);
    m.npm("typescript", "5.9.2", OLD);
    m.write(
        "~/.nvm/versions/node/v22.4.1/include/node/node_version.h",
        "",
        OLD,
    );
    m.program(
        "~/.nvm/versions/node/v22.4.1/bin/node",
        macho(&[LIB], &[]),
        OLD,
    );
    let venv = "~/.local/share/uv/tools/ruff-lsp";
    m.write(&format!("{venv}/uv-receipt.toml"), "[tool]\n", OLD);
    m.write(
        &format!("{venv}/pyvenv.cfg"),
        "home = /usr/bin\nversion = 3.14.0\n",
        OLD,
    );
    let site = "/opt/homebrew/lib/python3.14/site-packages";
    m.python_package(site, "requests", "2.32.0", OLD);
    m.extension("rust-lang.rust-analyzer", "0.4.1", OLD);
    m.install_history(&[
        ("macOS 26.1", "26.1", OLD - 40 * DAY, "softwareupdated"),
        ("macOS 26.2", "26.2", OLD, "softwareupdated"),
        (
            "Command Line Tools for Xcode 26.1",
            "26.1",
            OLD,
            "softwareupdated",
        ),
        ("Tablet Driver", "6.4", OLD, "installer"),
    ]);
    m.write(
        "/System/Library/CoreServices/SystemVersion.plist",
        plist(&[
            ("ProductName", "macOS"),
            ("ProductVersion", "26.2"),
            ("ProductBuildVersion", "25C1"),
        ]),
        OLD,
    );
    m.launch_agent("org.example.sync", "/usr/local/bin/sync-agent", OLD);
    m.write(
        "~/.zshrc",
        "export PATH=\"/opt/homebrew/bin:$PATH\"\nalias ll='ls -l'\nexport EDITOR=vim\n",
        OLD,
    );
    m.write(
        "~/.gitconfig",
        "[user]\n\tname = Sam\n[pull]\n\trebase = true\n",
        OLD,
    );
    m.write("~/.ssh/config", "Host box\n  HostName box.example\n", OLD);
    m.write(
        "~/.npmrc",
        "//registry.example/:_authToken=npm_a1b2c3d4e5f6a7b8c9d0\n",
        OLD,
    );
    m.write("~/.config/ghostty/config", "font-size = 14\n", OLD);
    m.write("~/.config/starship.toml", "add_newline = false\n", OLD);
    m.write("~/.cargo/config.toml", "[build]\njobs = 4\n", OLD);
    m.write("~/.claude/settings.json", "{\"model\": \"opus\"}\n", OLD);
    m.write(
        "~/.claude/skills/review/SKILL.md",
        "---\nname: review\n---\n",
        OLD,
    );
    m.write(
        "~/.claude.json",
        r#"{"numStartups": 4, "mcpServers": {"files": {"command": "npx", "args": ["files-mcp"]}}}"#,
        OLD,
    );
    m.write("/etc/hosts", "127.0.0.1 localhost\n", OLD);
    m.write("/etc/paths", "/usr/local/bin\n/usr/bin\n", OLD);
    m.program("/usr/bin/git", macho(&[LIB], &[]), OLD);
    m.program("/usr/bin/env", macho(&[LIB], &[]), OLD);
    m.program("/bin/ls", macho(&[LIB], &[]), OLD);
    m.program("/bin/zsh", macho(&[LIB], &[]), OLD);
    m.write("~/.zsh_history", ": 1780000000:0;ls\n", OLD);
    m
}

/// An Ubuntu machine, untouched for three months.
pub fn linux() -> Machine {
    let m = Machine::new(
        "linux",
        "/home/sam",
        "~/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    );
    m.write(
        "/etc/os-release",
        "NAME=\"Ubuntu\"\nID=ubuntu\nPRETTY_NAME=\"Ubuntu 26.04 LTS\"\n",
        OLD,
    );
    m.write(
        "/var/log/dpkg.log",
        format!("{} startup archives unpack\n", "2026-09-01 10:00:00"),
        OLD,
    );
    let lib = "/usr/lib/x86_64-linux-gnu";
    let loader = "/lib64/ld-linux-x86-64.so.2";
    m.write("/usr/lib64/ld-linux-x86-64.so.2", elf(&[], None, None), OLD);
    m.link("/lib64", "usr/lib64", OLD);
    m.link("/lib", "usr/lib", OLD);
    m.write("/etc/ld.so.conf", "include /etc/ld.so.conf.d/*.conf\n", OLD);
    m.write(
        "/etc/ld.so.conf.d/x86_64-linux-gnu.conf",
        format!("{lib}\n"),
        OLD,
    );
    m.write(&format!("{lib}/libc.so.6"), elf(&[], None, None), OLD);
    m.write(
        &format!("{lib}/libx265.so.4.1"),
        elf(&["libc.so.6"], None, None),
        OLD,
    );
    m.link(&format!("{lib}/libx265.so.215"), "libx265.so.4.1", OLD);
    m.write(
        &format!("{lib}/libssl.so.3"),
        elf(&["libc.so.6"], None, None),
        OLD,
    );
    m.program(
        "/usr/bin/ffmpeg",
        elf(&["libx265.so.215", "libc.so.6"], None, Some(loader)),
        OLD,
    );
    m.program("/usr/bin/jq", elf(&["libc.so.6"], None, Some(loader)), OLD);
    m.program("/usr/bin/env", elf(&["libc.so.6"], None, Some(loader)), OLD);
    m.program(
        "/usr/bin/node",
        elf(&["libssl.so.3", "libc.so.6"], None, Some(loader)),
        OLD,
    );
    m.deb(
        "libc6",
        "2.43-1",
        &[
            &format!("{lib}/libc.so.6"),
            "/usr/lib64/ld-linux-x86-64.so.2",
        ],
    );
    m.deb(
        "libx265-215",
        "4.1-2",
        &[
            &format!("{lib}/libx265.so.4.1"),
            &format!("{lib}/libx265.so.215"),
        ],
    );
    m.deb("libssl3", "3.5.1-1", &[&format!("{lib}/libssl.so.3")]);
    m.deb("ffmpeg", "8.0-1", &["/usr/bin/ffmpeg"]);
    m.deb("jq", "1.8.1-1", &["/usr/bin/jq"]);
    m.deb("nodejs", "24.1.0-1", &["/usr/bin/node"]);
    m.npm("typescript", "5.9.2", OLD);
    m.write("/etc/hosts", "127.0.0.1 localhost\n", OLD);
    m.write(
        "/etc/environment",
        "PATH=\"/usr/local/bin:/usr/bin\"\n",
        OLD,
    );
    m.write("/etc/ssh/sshd_config", "PermitRootLogin no\n", OLD);
    m.write(
        "/etc/apt/sources.list",
        "deb http://archive.example stable main\n",
        OLD,
    );
    m.write(
        "/etc/systemd/system/backup.service",
        "[Service]\nExecStart=/usr/local/bin/backup\n",
        OLD,
    );
    m.write("~/.bashrc", "alias ll='ls -l'\nexport EDITOR=vim\n", OLD);
    m.write("~/.profile", "PATH=\"$HOME/.local/bin:$PATH\"\n", OLD);
    m.write("~/.gitconfig", "[user]\n\tname = Sam\n", OLD);
    m.write("~/.config/nvim/init.lua", "vim.o.number = true\n", OLD);
    m.write(
        "~/.config/systemd/user/sync.service",
        "[Service]\nExecStart=/usr/bin/sync-agent\n",
        OLD,
    );
    m
}

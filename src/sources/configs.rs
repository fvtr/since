//! Config files: shells, git, ssh, editors, coding agents, a few in /etc.
//!
//! Without a snapshot there is only the date. With one, the changed lines.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ctx::{Ctx, Os};
use crate::model::{Act, Event, Found, Item, Kind, Sure, Watched};
use crate::redact;

/// Configs bigger than this are compared, not shown.
const SHOW: usize = 128 << 10;

/// Shell files read by every new terminal.
pub fn shell_files(ctx: &Ctx) -> Vec<PathBuf> {
    let zdot = ctx.var_dir("ZDOTDIR").unwrap_or_else(|| ctx.home.clone());
    let config = ctx.config_dir();
    let mut files: Vec<PathBuf> = [".zshenv", ".zprofile", ".zshrc", ".zlogin"]
        .iter()
        .map(|f| zdot.join(f))
        .collect();
    for f in [
        ".bashrc",
        ".bash_profile",
        ".bash_login",
        ".bash_aliases",
        ".profile",
        ".inputrc",
        ".cshrc",
        ".tcshrc",
        ".kshrc",
        ".xonshrc",
    ] {
        files.push(ctx.home(f));
    }
    if zdot != ctx.home {
        files.push(ctx.home(".zshenv"));
        files.push(ctx.home(".zshrc"));
    }
    for f in [
        "fish/config.fish",
        "nushell/config.nu",
        "nushell/env.nu",
        "powershell/Microsoft.PowerShell_profile.ps1",
        "powershell/profile.ps1",
        "environment.d/envvars.conf",
    ] {
        files.push(config.join(f));
    }
    for dir in ["fish/conf.d", "fish/functions"] {
        files.extend(plain_files(ctx, &config.join(dir)));
    }
    match ctx.os {
        Os::Windows => {
            for dir in ["Documents", "OneDrive/Documents"] {
                for shell in ["PowerShell", "WindowsPowerShell"] {
                    for name in ["Microsoft.PowerShell_profile.ps1", "profile.ps1"] {
                        files.push(ctx.home(dir).join(shell).join(name));
                    }
                }
            }
        }
        _ => {
            for f in [
                "/etc/zshenv",
                "/etc/zprofile",
                "/etc/zshrc",
                "/etc/zsh/zshenv",
                "/etc/zsh/zprofile",
                "/etc/zsh/zshrc",
                "/etc/bashrc",
                "/etc/bash.bashrc",
                "/etc/profile",
                "/etc/environment",
                "/etc/paths",
                "/etc/shells",
            ] {
                files.push(f.into());
            }
            for dir in ["/etc/profile.d", "/etc/paths.d"] {
                files.extend(plain_files(ctx, Path::new(dir)));
            }
        }
    }
    files.dedup();
    files
}

fn plain_files(ctx: &Ctx, dir: &Path) -> Vec<PathBuf> {
    ctx.fs
        .list(dir)
        .into_iter()
        .filter(|e| !e.is_dir && !e.name.starts_with('.') && !e.name.ends_with('~'))
        .map(|e| e.path)
        .collect()
}

pub fn configs(ctx: &Ctx) -> Found {
    let mut found = Found::inventory();
    let mut done: Vec<PathBuf> = Vec::new();
    let mut add = |path: PathBuf, kind: Kind, dated: bool| {
        if done.contains(&path) {
            return;
        }
        if let Some(file) = watch(ctx, &path, kind, dated) {
            found.files.push(file);
        }
        done.push(path);
    };

    for file in shell_files(ctx) {
        add(file, Kind::Shell, true);
    }
    let config = ctx.config_dir();
    let support = ctx.app_support();
    for f in [
        ".gitconfig",
        ".ssh/config",
        ".ssh/authorized_keys",
        ".npmrc",
        ".yarnrc",
        ".yarnrc.yml",
        ".netrc",
        ".pypirc",
        ".condarc",
        ".curlrc",
        ".wgetrc",
        ".cargo/config.toml",
        ".cargo/config",
        ".cargo/credentials.toml",
        ".docker/config.json",
        ".docker/daemon.json",
        ".kube/config",
        ".aws/config",
        ".aws/credentials",
        ".gnupg/gpg.conf",
        ".gnupg/gpg-agent.conf",
        ".m2/settings.xml",
        ".gradle/gradle.properties",
        ".gradle/init.gradle",
        ".tool-versions",
        ".tmux.conf",
        ".vimrc",
        ".vim/vimrc",
        ".pip/pip.conf",
        "Library/Application Support/pip/pip.conf",
        ".wslconfig",
        ".nvm/alias/default",
        ".pyenv/version",
        ".rbenv/version",
        ".git-credentials",
        ".hammerspoon/init.lua",
    ] {
        add(ctx.home(f), Kind::Config, true);
    }
    for f in ["pip/pip.ini", "npm/etc/npmrc"] {
        if ctx.os == Os::Windows {
            add(support.join(f), Kind::Config, true);
        }
    }
    for editor in ["Code", "Code - Insiders", "VSCodium", "Cursor", "Windsurf"] {
        for f in ["settings.json", "keybindings.json", "mcp.json"] {
            add(
                support.join(editor).join("User").join(f),
                Kind::Config,
                true,
            );
        }
    }

    // Any other ~/.somethingrc.
    for entry in ctx.fs.list(&ctx.home) {
        if entry.is_dir || !entry.name.starts_with('.') {
            continue;
        }
        let name = entry.name.as_str();
        let is_config = name.ends_with("rc")
            || [".conf", ".toml", ".yaml", ".yml", ".cfg", ".ini"]
                .iter()
                .any(|e| name.ends_with(e));
        if is_config && !stateful(name) {
            add(entry.path, Kind::Config, true);
        }
    }

    // ~/.config: its files, and one level of folders.
    for entry in ctx.fs.list(&config) {
        if !entry.is_dir && !entry.is_link {
            if config_name(&entry.name) {
                add(entry.path, Kind::Config, true);
            }
        } else if !entry.name.starts_with('.') && !stateful_dir(&entry.name) {
            for inner in ctx.fs.list(&entry.path) {
                if !inner.is_dir && config_name(&inner.name) {
                    add(inner.path, Kind::Config, true);
                }
            }
        }
    }

    // Coding agents.
    for f in [
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".claude/CLAUDE.md",
        ".claude/keybindings.json",
        ".codex/config.toml",
        ".codex/AGENTS.md",
        ".codex/hooks.json",
        ".cursor/mcp.json",
        ".cursor/hooks.json",
        ".gemini/settings.json",
        ".gemini/GEMINI.md",
        ".codeium/windsurf/mcp_config.json",
        ".copilot/mcp-config.json",
        ".copilot/config.json",
        ".aider.conf.yml",
        ".config/opencode/opencode.json",
        ".config/goose/config.yaml",
    ] {
        // Rewritten with every session, so its date means nothing.
        let dated = f != ".copilot/config.json";
        add(ctx.home(f), Kind::Agent, dated);
    }
    add(
        support.join("Claude/claude_desktop_config.json"),
        Kind::Agent,
        true,
    );

    // Network, and the certificates the system trusts.
    match ctx.os {
        Os::Windows => {
            let etc = PathBuf::from(r"C:\Windows\System32\drivers\etc");
            add(etc.join("hosts"), Kind::Network, true);
        }
        _ => {
            add("/etc/hosts".into(), Kind::Network, true);
            // Changes with every network: only worth a word when it differs
            // from the last run.
            add("/etc/resolv.conf".into(), Kind::Network, false);
            for f in [
                "/etc/ssh/sshd_config",
                "/etc/ssh/ssh_config",
                "/etc/sudoers",
                "/etc/pf.conf",
            ] {
                add(f.into(), Kind::Config, true);
            }
        }
    }

    // One key of a file that is otherwise all state.
    let state = ctx.home(".claude.json");
    if let (Some(bytes), Some(stat)) = (ctx.fs.read(&state), ctx.fs.stat(&state)) {
        if let Some(servers) = servers(&bytes) {
            found.files.push(Watched {
                label: format!("{} (MCP servers)", ctx.short(&state)),
                path: state,
                kind: Kind::Agent,
                secret: false,
                written: stat.written,
                bytes: servers.0.into_bytes(),
                show: Some(servers.1),
                dated: false,
            });
        }
    }
    agent_parts(ctx, &mut found);
    trust(ctx, &mut found);
    found
}

/// Skills, agents, commands and hooks: a file or folder each.
fn agent_parts(ctx: &Ctx, found: &mut Found) {
    for (agent, base) in [
        ("claude", ".claude"),
        ("codex", ".codex"),
        ("cursor", ".cursor"),
        ("gemini", ".gemini"),
        ("agents", ".agents"),
    ] {
        for (part, word) in [
            ("skills", "skill"),
            ("agents", "agent"),
            ("commands", "command"),
            ("hooks", "hook"),
            ("prompts", "prompt"),
            ("rules", "rule"),
        ] {
            for entry in ctx.fs.list(ctx.home(base).join(part)) {
                if entry.name.starts_with('.') {
                    continue;
                }
                let main = entry.path.join("SKILL.md");
                let stat = if entry.is_link {
                    ctx.fs.stat_link(&entry.path)
                } else if entry.is_dir {
                    ctx.fs.stat(&main).or_else(|| ctx.fs.stat(&entry.path))
                } else {
                    ctx.fs.stat(&entry.path)
                };
                let Some(stat) = stat else { continue };
                let name = entry.name.trim_end_matches(".md");
                let content = ctx.fs.read(&main).or_else(|| ctx.fs.read(&entry.path));
                let mut item = Item::new(Kind::Agent, name, None)
                    .seen(stat.arrived, Sure::File)
                    .mark(content)
                    .path(&entry.path)
                    .why(format!("date of {}", ctx.short(&entry.path)));
                item.id = entry.path.display().to_string();
                item.notes.push(format!("{agent} {word}"));
                found.items.push(item);
            }
        }
    }
}

/// Root certificates, by date only.
fn trust(ctx: &Ctx, found: &mut Found) {
    let (dir, name): (&str, &str) = match ctx.os {
        Os::Mac => ("/Library/Keychains/System.keychain", "system keychain"),
        Os::Linux => ("/usr/local/share/ca-certificates", "trusted certificates"),
        Os::Windows => return,
    };
    if let Some(stat) = ctx.fs.stat(dir).filter(|s| ctx.in_window(s.written)) {
        // An empty folder only says that a package was installed.
        if stat.is_dir && ctx.fs.list(dir).is_empty() {
            return;
        }
        found.events.push(
            Event::new("config", Kind::Network, Act::Edited, name, stat.written)
                .note("certificates and system passwords")
                .why(format!("date of {dir}"))
                .path(dir),
        );
    }
}

/// Reads one config for comparing and showing.
pub fn watch(ctx: &Ctx, path: &Path, kind: Kind, dated: bool) -> Option<Watched> {
    let stat = ctx.fs.stat(path).filter(|s| s.is_file)?;
    let bytes = ctx.fs.read(path).unwrap_or_default();
    let secret = redact::is_secret_file(path);
    let show = if secret || bytes.len() > SHOW || bytes.contains(&0) {
        None
    } else if let Some((_, summary)) = servers(&bytes).filter(|_| is_mcp(path)) {
        Some(summary)
    } else {
        Some(redact::text(&String::from_utf8_lossy(&bytes)))
    };
    Some(Watched {
        label: ctx.short(path),
        path: path.to_path_buf(),
        kind,
        secret,
        written: stat.written,
        bytes,
        show,
        dated,
    })
}

fn is_mcp(path: &Path) -> bool {
    path.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        n.contains("mcp") || n == "claude_desktop_config.json"
    })
}

/// MCP servers as "name: program". Their arguments and environment often hold
/// keys, so those are compared but never shown.
fn servers(bytes: &[u8]) -> Option<(String, String)> {
    let json: Value = serde_json::from_slice(bytes).ok()?;
    let list = json
        .get("mcpServers")
        .or_else(|| json.get("servers"))?
        .as_object()?;
    let mut lines = String::new();
    for (name, server) in list {
        let runs = server["command"]
            .as_str()
            .map(|c| c.rsplit(['/', '\\']).next().unwrap_or(c).to_string())
            .or_else(|| {
                let url = server["url"].as_str()?;
                let host = url.split("://").nth(1)?.split(['/', '?']).next()?;
                Some(host.rsplit('@').next()?.to_string())
            })
            .unwrap_or_default();
        lines.push_str(&redact::line(&format!("{name}: {runs}")));
        lines.push('\n');
    }
    Some((serde_json::to_string(list).ok()?, lines))
}

pub fn config_name(name: &str) -> bool {
    if stateful(name) || name.ends_with('~') || name.ends_with(".bak") {
        return false;
    }
    let lower = name.to_lowercase();
    let (stem, ext) = lower.rsplit_once('.').unwrap_or((&lower, ""));
    match ext {
        "toml" | "yaml" | "yml" | "conf" | "cfg" | "ini" | "lua" | "kdl" | "fish" | "nu"
        | "config" | "vim" | "jsonc" | "json5" | "ron" | "el" => true,
        // Programs love to keep their state in JSON.
        "json" => [
            "config",
            "settings",
            "keybindings",
            "keymap",
            "preferences",
            "opencode",
        ]
        .iter()
        .any(|s| stem.contains(s)),
        "" => matches!(stem, "config" | "ignore" | "attributes") || stem.ends_with("rc"),
        _ => false,
    }
}

/// Files that change by themselves.
pub fn stateful(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "history",
        "cache",
        "state",
        "session",
        "recent",
        "log",
        "window",
        "lock",
        "hist",
        "cookie",
        "telemetry",
        "analytics",
        "backup",
        "zcompdump",
        "lastrun",
        "dump",
    ]
    .iter()
    .any(|w| name.contains(w) && !name.starts_with("logind") && name != ".tmux.conf")
}

/// Folders in ~/.config that belong to programs with a lot of state.
fn stateful_dir(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "chrome",
        "chromium",
        "brave",
        "vivaldi",
        "opera",
        "edge",
        "discord",
        "slack",
        "code",
        "electron",
        "pulse",
        "dconf",
        "ibus",
        "configstore",
        "gcloud",
        "libreoffice",
        "obs",
        "session",
        "cache",
        "menus",
        "enchant",
        "goa-1.0",
        "evolution",
        "nautilus",
        "update-notifier",
        "signal",
        "element",
        "teams",
        "zoom",
        "spotify",
        "unity",
        "blender",
        "systemd",
        "autostart",
    ]
    .iter()
    .any(|w| name == *w || name.contains(&format!("{w}-")) || name.contains(&format!("-{w}")))
}

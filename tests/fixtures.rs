//! One made-up machine per test: change one thing, read the answer.
#![cfg(unix)]

mod machine;

use machine::*;

#[test]
fn nothing_changed_prints_nothing() {
    for m in [mac(), linux()] {
        assert_eq!(m.changes(&["30d"]), [""; 0], "{}", m.os);
        // Not after a first run remembered everything either.
        m.since(&["30d"]);
        assert_eq!(m.changes(&["30d"]), [""; 0], "{}", m.os);
        let text = m.since(&["30d"]).out;
        assert!(text.contains("Nothing changed since"), "{text}");
        let json = m.json(&["200d"]);
        assert!(
            json["changes"].as_array().unwrap().len() > 5,
            "the machine is not empty"
        );
    }
}

/// Tools rewrite their files with the same content all the time. Once a run of
/// `since` knows the content, that is not a change.
#[test]
fn rewritten_files_are_not_changes() {
    for make in [mac as fn() -> Machine, linux] {
        let m = make();
        m.earlier_run(NOW - 2 * DAY);
        m.touch_all(NOW - HOUR);
        assert_eq!(m.changes(&["yesterday"]), [""; 0], "{}", m.os);
    }
}

#[test]
fn nothing_changed_for_any_command() {
    for m in [mac(), linux()] {
        for name in ["ffmpeg", "node", "jq", "tsc", "typescript", "env"] {
            let answer = m.since(&["30d", name, "--no-save"]);
            if answer.code != 0 {
                assert!(answer.err.contains("no command called"), "{}", answer.err);
                continue;
            }
            assert!(
                answer.out.contains("changed since"),
                "{} {}",
                m.os,
                answer.out
            );
            assert_eq!(m.changes(&["30d", name]), [""; 0], "{} {name}", m.os);
        }
    }
}

type Change = (&'static str, fn(&Machine), &'static [&'static str]);

/// What is changed, how, and all that may be reported. Each runs on its own
/// machine, twice: with only the dates to go by, and after an earlier run.
const MAC: &[Change] = &[
    (
        "brew upgrade",
        |m| {
            m.brew_library("x265", "4.2", NOW - DAY, &[]);
            m.brew_remove("x265", "4.1");
        },
        &["homebrew x265 4.1 -> 4.2"],
    ),
    (
        "brew install",
        |m| {
            m.brew_program("ripgrep", "15.1", NOW - HOUR, &[]);
        },
        &["homebrew ripgrep ? -> 15.1"],
    ),
    (
        "cask upgrade also replaces the app",
        |m| {
            m.cask("ghostty", "1.5.0", NOW - DAY);
            m.app("Ghostty", "1.5.0", NOW - DAY);
        },
        &["homebrew ghostty 1.4.0 -> 1.5.0"],
    ),
    (
        "an app updates itself",
        |m| {
            m.app("Paper Notes", "3.3", NOW - 2 * HOUR);
        },
        &["apps Paper Notes 3.2 -> 3.3"],
    ),
    (
        "npm install -g",
        |m| {
            m.npm("typescript", "6.0.1", NOW - DAY);
        },
        &["npm typescript 5.9.2 -> 6.0.1"],
    ),
    (
        "pip install",
        |m| {
            let site = "/opt/homebrew/lib/python3.14/site-packages";
            m.remove(&format!("{site}/requests-2.32.0.dist-info"));
            m.python_package(site, "requests", "2.33.0", NOW - DAY);
        },
        &["pip requests 2.32.0 -> 2.33.0"],
    ),
    (
        "nvm install",
        |m| {
            m.program("~/.nvm/versions/node/v24.0.0/bin/node", "x", NOW - DAY);
        },
        &["tools node ? -> 24.0.0"],
    ),
    (
        "an editor extension",
        |m| {
            m.extension("rust-lang.rust-analyzer", "0.4.2", NOW - DAY);
            m.remove("~/.vscode/extensions/rust-lang.rust-analyzer-0.4.1");
        },
        &["extensions rust-lang.rust-analyzer 0.4.1 -> 0.4.2"],
    ),
    (
        "a system update",
        |m| {
            m.install_history(&[
                ("macOS 26.2", "26.2", OLD, "softwareupdated"),
                ("Tablet Driver", "6.4", OLD, "installer"),
                ("macOS 26.3", "26.3", NOW - DAY, "softwareupdated"),
            ]);
            m.write(
                "/System/Library/CoreServices/SystemVersion.plist",
                plist(&[("ProductVersion", "26.3")]),
                NOW - DAY,
            );
        },
        &["macos macOS 26.2 -> 26.3"],
    ),
    (
        "something new starts at login",
        |m| {
            m.launch_agent("org.example.helper", "/opt/helper/run", NOW - DAY);
        },
        &["startup org.example.helper ? -> ?"],
    ),
    (
        "a shell config",
        |m| {
            m.append("~/.zshrc", "export PATH=\"$HOME/bin:$PATH\"\n", NOW - DAY);
        },
        &["config ~/.zshrc ? -> ?"],
    ),
    (
        "a config in ~/.config",
        |m| {
            m.write("~/.config/ghostty/config", "font-size = 15\n", NOW - DAY);
        },
        &["config ~/.config/ghostty/config ? -> ?"],
    ),
    (
        "the hosts file",
        |m| {
            m.append("/etc/hosts", "10.0.0.1 box\n", NOW - DAY);
        },
        &["config /etc/hosts ? -> ?"],
    ),
    (
        "a new agent skill",
        |m| {
            m.write(
                "~/.claude/skills/deploy/SKILL.md",
                "---\nname: deploy\n---\n",
                NOW - DAY,
            );
        },
        &["config deploy ? -> ?"],
    ),
    (
        "a script copied into the PATH",
        |m| {
            m.program("~/.local/bin/deploy", "#!/bin/sh\n", NOW - DAY);
        },
        &["command deploy ? -> ?"],
    ),
];

const LINUX: &[Change] = &[
    (
        "apt upgrade",
        |m| {
            let lib = "/usr/lib/x86_64-linux-gnu/libx265.so.4.1";
            m.write(
                lib,
                since::links::make::elf(&["libc.so.6"], None, None),
                NOW - 9 * DAY,
            );
            m.deb_upgrade("libx265-215", "4.1-2", "4.1-3", NOW - DAY, &[lib]);
        },
        &["apt libx265-215 4.1-2 -> 4.1-3"],
    ),
    (
        "apt install",
        |m| {
            m.program("/usr/bin/rg", "x", NOW - DAY);
            m.deb_upgrade("ripgrep", "<none>", "15.1-1", NOW - DAY, &["/usr/bin/rg"]);
        },
        &["apt ripgrep ? -> 15.1-1"],
    ),
    (
        "a config in /etc",
        |m| {
            m.write("/etc/ssh/sshd_config", "PermitRootLogin yes\n", NOW - DAY);
        },
        &["config /etc/ssh/sshd_config ? -> ?"],
    ),
    (
        "a new service",
        |m| {
            m.write(
                "/etc/systemd/system/helper.service",
                "[Service]\nExecStart=/opt/run\n",
                NOW - DAY,
            );
        },
        &["startup helper.service ? -> ?"],
    ),
    (
        "a config in the home folder",
        |m| {
            m.append("~/.bashrc", "export FOO=1\n", NOW - DAY);
        },
        &["config ~/.bashrc ? -> ?"],
    ),
    (
        "npm install -g",
        |m| {
            m.npm("typescript", "6.0.1", NOW - DAY);
        },
        &["npm typescript 5.9.2 -> 6.0.1"],
    ),
];

fn one_line_each(make: fn() -> Machine, table: &[Change], remembered: bool) {
    let mut wrong = Vec::new();
    for (title, change, expected) in table {
        let m = make();
        if remembered {
            m.earlier_run(NOW - 3 * DAY);
        }
        change(&m);
        let got = m.changes(&["2d"]);
        // Without an earlier run some sources can't know the old version.
        let same = got.len() == expected.len()
            && got.iter().zip(*expected).all(|(g, e)| {
                g == e || !remembered && split(g).0 == split(e).0 && split(g).1 == "?"
            });
        if !same {
            wrong.push(format!(
                "{title}\n  expected {expected:?}\n  got      {got:?}"
            ));
        }
        // After it happened there was nothing.
        let none = m.changes(&["20m"]);
        if !none.is_empty() {
            wrong.push(format!("{title}: {none:?} in the last 20 minutes"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn one_change_is_one_line_on_a_mac() {
    one_line_each(mac, MAC, false);
}

#[test]
fn one_change_is_one_line_on_a_mac_after_a_run() {
    one_line_each(mac, MAC, true);
}

#[test]
fn one_change_is_one_line_on_linux() {
    one_line_each(linux, LINUX, false);
}

#[test]
fn one_change_is_one_line_on_linux_after_a_run() {
    one_line_each(linux, LINUX, true);
}

/// ("homebrew x265 -> 4.2", "4.1")
fn split(line: &str) -> (String, String) {
    let (left, to) = line.split_once(" -> ").expect("an arrow");
    let (name, from) = left.rsplit_once(' ').expect("a from");
    (format!("{name} -> {to}"), from.to_string())
}

#[test]
fn a_changed_library_answers_for_the_command() {
    let m = mac();
    m.brew_library("x265", "4.2", NOW - 26 * HOUR, &[]);
    m.link(
        "/opt/homebrew/bin/x265",
        "../Cellar/x265/4.2/bin/x265",
        NOW - 26 * HOUR,
    );
    m.brew_library("zstd", "4.2", NOW - 26 * HOUR, &[]);
    let text = m.since(&["yesterday", "ffmpeg", "--no-save"]).out;
    assert!(
        text.contains("`ffmpeg` itself didn't change. `x265`, a library it loads,"),
        "{text}"
    );
    assert!(!text.contains("zstd"), "{text}");
    assert_eq!(
        m.changes(&["yesterday", "ffmpeg"]),
        ["homebrew x265 4.1 -> 4.2"]
    );
    assert_eq!(m.changes(&["yesterday", "jq"]), [""; 0]);
    let text = m.since(&["yesterday", "jq", "--no-save"]).out;
    assert!(text.contains("Nothing `jq` uses changed since"), "{text}");

    let m = linux();
    let lib = "/usr/lib/x86_64-linux-gnu/libx265.so.4.1";
    m.deb_upgrade("libx265-215", "4.1-2", "4.1-3", NOW - DAY, &[lib]);
    m.deb_upgrade(
        "libssl3",
        "3.5.1-1",
        "3.5.2-1",
        NOW - DAY,
        &["/usr/lib/x86_64-linux-gnu/libssl.so.3"],
    );
    assert_eq!(
        m.changes(&["2d", "ffmpeg"]),
        ["apt libx265-215 4.1-2 -> 4.1-3"]
    );
    assert_eq!(
        m.changes(&["2d", "node"]),
        ["apt libssl3 3.5.1-1 -> 3.5.2-1"]
    );
}

#[test]
fn a_missing_library_is_named() {
    let m = mac();
    m.remove("/opt/homebrew/opt/x265");
    m.brew_remove("x265", "4.1");
    let text = m.since(&["yesterday", "ffmpeg", "--no-save"]).out;
    assert!(
        text.contains("`ffmpeg` loads `libx265.dylib`, and that file isn't there"),
        "{text}"
    );
}

#[test]
fn a_new_python_brings_pip_along() {
    let m = mac();
    let python = "~/.local/share/uv/python/cpython-3.13.9-macos-aarch64-none";
    m.program(&format!("{python}/bin/python3.13"), "x", NOW - HOUR);
    m.write(&format!("{python}/BUILD"), "x", NOW - HOUR);
    let site = format!("{python}/lib/python3.13/site-packages");
    m.python_package(&site, "pip", "26.3", NOW - HOUR);
    m.python_package(&site, "setuptools", "84.0", NOW - HOUR);
    let changes = m.changes(&["yesterday"]);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert!(changes[0].contains("python"), "{changes:?}");
    // Upgraded later on its own: that one counts.
    m.python_package(&site, "pip", "26.4", NOW - 60);
    let changes = m.changes(&["yesterday"]);
    assert_eq!(changes.len(), 2, "{changes:?}");
}

#[test]
fn a_new_node_in_front_of_the_old_one() {
    let mut m = mac();
    m.path = format!(
        "/opt/homebrew/bin:{}/.nvm/versions/node/v22.4.1/bin:/usr/bin:/bin",
        m.home
    );
    m.brew_program("node", "26.4.0", NOW - DAY, &[]);
    m.brew_remove("node", "26.3.0");
    let text = m.since(&["yesterday", "node", "--no-save"]).out;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(text.contains("in front of ~/.nvm (22.4.1)"), "{text}");
    let text = m.since(&["yesterday", "--no-save"]).out;
    assert!(text.contains("in front of ~/.nvm (22.4.1)"), "{text}");
}

#[test]
fn a_command_that_moved_is_one_line() {
    let mut m = mac();
    m.path = format!(
        "/opt/homebrew/bin:{}/.nvm/versions/node/v22.4.1/bin:/usr/bin:/bin",
        m.home
    );
    m.brew_remove("node", "26.3.0");
    m.remove("/opt/homebrew/bin/node");
    m.earlier_run(NOW - 3 * DAY);
    m.brew_program("node", "26.4.0", NOW - DAY, &[]);
    assert_eq!(m.changes(&["2d"]), ["homebrew node ? -> 26.4.0"]);
    let text = m.since(&["2d", "--no-save"]).out;
    assert!(
        text.contains("26.4.0 (new)  homebrew · now in front of ~/.nvm (22.4.1)"),
        "{text}"
    );
    // And back again.
    m.now = NOW + DAY;
    m.since(&["2d"]);
    m.brew_remove("node", "26.4.0");
    m.remove("/opt/homebrew/bin/node");
    m.now = NOW + 3 * DAY;
    assert_eq!(
        m.changes(&["yesterday"]),
        [
            "homebrew node 26.4.0 -> ?",
            "path node /opt/homebrew/bin/node -> ~/.nvm (22.4.1)"
        ]
    );
}

#[test]
fn lines_of_a_config_are_known_after_one_run() {
    let m = mac();
    m.earlier_run(NOW - 3 * DAY);
    m.append("~/.zshrc", "export PATH=\"$HOME/bin:$PATH\"\n", NOW - DAY);
    let text = m.since(&["yesterday", "--no-save"]).out;
    assert!(text.contains("1 line added"), "{text}");
    assert!(text.contains("+ export PATH=\"$HOME/bin:$PATH\""), "{text}");
}

#[test]
fn asking_again_gives_the_same_answer() {
    let m = mac();
    m.write("~/.zshrc", "a=1\n", NOW - DAY);
    // The first question, an hour ago, is what saved the only earlier run.
    m.earlier_run(NOW - DAY / 24);
    let text = m.since(&["2d", "--no-save"]).out;
    assert!(text.contains("~/.zshrc"), "{text}");
}

/// Homebrew's receipt says what it installed, not what the app made of itself.
#[test]
fn a_cask_that_updated_itself() {
    let m = mac();
    m.cask("moon", "3.8.5", NOW - 2 * DAY);
    m.app("Moon", "3.8.7", NOW - DAY);
    let json = m.json(&["3d"]);
    let all = json["changes"].as_array().unwrap();
    assert_eq!(all.len(), 1, "{json}");
    assert_eq!(all[0]["from"], "3.8.5", "{json}");
    assert_eq!(all[0]["to"], "3.8.7", "{json}");
    assert_eq!(all[0]["unix"], NOW - DAY, "{json}");
    // The same version, written another way, is no update.
    let m = mac();
    m.cask("moon", "3.8.5-arm64", NOW - 2 * DAY);
    m.app("Moon", "3.8.5", NOW - DAY);
    let json = m.json(&["3d"]);
    assert_eq!(json["changes"][0]["to"], "3.8.5-arm64", "{json}");
}

#[test]
fn only_its_own_config_is_its_config() {
    let m = mac();
    m.program("/opt/homebrew/bin/cargo", "x", OLD);
    m.program("/opt/homebrew/bin/moon", "x", OLD);
    m.write("~/.cargo/.crates.toml", "b = 1\n", NOW - DAY);
    m.write("~/.cargo/advisory-dbs/x/.git/HEAD", "ref\n", NOW - DAY);
    m.write("~/.cargo/advisory-dbs/x/support.toml", "c = 1\n", NOW - DAY);
    // The settings of an app called Moon, on a disk that ignores case.
    m.write(
        "~/Library/Application Support/Moon/config.json",
        "{}\n",
        NOW - DAY,
    );
    let names = |name: &str| -> Vec<String> {
        m.json(&["2d", name])["changes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["relation"] == "its config")
            .map(|c| c["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(names("cargo"), [""; 0]);
    m.write("~/.cargo/config.toml", "a = 1\n", NOW - DAY);
    assert_eq!(names("cargo"), ["~/.cargo/config.toml"]);
    assert_eq!(names("moon"), [""; 0]);
}

/// `/opt/homebrew` is a git repository, and casks put wrappers inside it.
#[test]
fn a_cask_does_not_come_from_the_repository_of_homebrew() {
    let m = mac();
    let (a, b) = ("a".repeat(40), "b".repeat(40));
    m.write(
        "/opt/homebrew/.git/logs/HEAD",
        format!("{a} {b} x <x@example.com> {} +0000\tpull: x\n", NOW - DAY),
        NOW - DAY,
    );
    m.program(
        "/opt/homebrew/Caskroom/moon/1.0/wrap/moon",
        "#!/bin/sh\n",
        OLD,
    );
    m.link(
        "/opt/homebrew/bin/moon",
        "/opt/homebrew/Caskroom/moon/1.0/wrap/moon",
        OLD,
    );
    let json = m.json(&["2d", "moon"]);
    assert_eq!(json["changes"], serde_json::json!([]), "{json}");
}

#[test]
fn a_narrow_terminal_still_says_what_is_hidden() {
    let m = mac();
    m.program("/usr/local/bin/tool", "x", OLD);
    m.program("/opt/homebrew/bin/tool", "x", NOW - DAY);
    for columns in ["40", "66", "120"] {
        let answer = m.since_with(&["2d"], &[("COLUMNS", columns), ("CLICOLOR_FORCE", "1")]);
        assert!(
            answer.out.contains("in front of /usr/local/bin/tool"),
            "{columns}: {}",
            answer.out
        );
    }
}

/// `since yesterday ./tool.py`: the interpreter and what that loads.
#[test]
fn a_script_of_ones_own() {
    for line in ["#!/usr/bin/env python3", "#!/opt/homebrew/bin/python3"] {
        let m = mac();
        m.program("~/bin/tool", format!("{line}\nprint(1)\n"), OLD);
        m.program("/opt/homebrew/bin/python3", "x", NOW - DAY);
        let tool = format!("{}/bin/tool", m.home);
        let json = m.json(&["2d", &tool]);
        let found = json["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["relation"].as_str().unwrap().contains("runs it"));
        assert!(found, "{line}: {json}");
    }
}

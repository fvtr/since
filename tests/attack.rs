//! What an attacker or a careless user leaves on a machine: secrets in every
//! quoting style, hostile names, files that never answer.
#![cfg(unix)]

mod machine;

use machine::*;
use std::process::Command;
use std::time::{Duration, Instant};

/// File, text, where `{}` is the secret. Every one is a real way to write it.
const PLACES: &[(&str, &str)] = &[
    (
        "~/.zshrc",
        "alias d='curl https://x.example/deploy --token {}'\n",
    ),
    ("~/.zshrc", "# the old db password was {}\n"),
    ("~/.zshrc", "alias db='mysql -u root -p{} shop'\n"),
    ("~/.zshrc", "alias s='sshpass -p {} ssh box'\n"),
    ("~/.zshrc", "alias c='curl -u sam:{} https://x.example'\n"),
    ("~/.zshrc", "alias r='redis-cli -h db -a {} ping'\n"),
    ("~/.zshrc", "docker login -u sam -p {} registry.example\n"),
    ("~/.zshrc", "export API_KEY2={}\n"),
    ("~/.zshrc", "export VPN_PASSCODE={}\n"),
    ("~/.zshrc", "export TOKEN=\\\n{}\n"),
    ("~/.zshrc", "x --password \\\n  {}\n"),
    ("~/.zshrc", "export TOKENS=(\n{}\n)\n"),
    ("~/.zshrc", "export DB=postgres://sam:a/{}@db.example/x\n"),
    (
        "~/.zshrc",
        "export HOOK=https://discord.com/api/webhooks/1234567890/{}\n",
    ),
    (
        "~/.zshrc",
        "export HOOK=https://hooks.slack.com/services/T0A/B0B/{}\n",
    ),
    (
        "~/.zshrc",
        "export TG=https://api.telegram.org/bot123456:{}/send\n",
    ),
    ("~/.config/tool/config.yaml", "tokens:\n- {}\n"),
    ("~/.config/tool/config.yaml", "args:\n  - --token\n  - {}\n"),
    ("~/.config/tool/config.yaml", "password: >\n\n  {}\n"),
    (
        "~/.config/tool/config.json",
        "{\"args\": [\n  \"--api-key\",\n  \"{}\"\n]}\n",
    ),
    (
        "~/.config/tool/config.json",
        "{\"credentials\": {\n \"a\": {\"id\": \"x\"},\n \"b\": \"{}\"\n}}\n",
    ),
    (
        "~/.config/tool/config.toml",
        "secrets = [ \"a\",\n  \"{}\",\n]\n",
    ),
    ("~/.m2/settings.xml", "<password>\n{}\n</password>\n"),
    ("~/.curlrc", "user = \"sam:{}\"\n"),
    (
        "~/.condarc",
        "channels:\n  - https://conda.example/t/{}/main\n",
    ),
];

fn plain_snapshots(m: &Machine) -> String {
    use std::io::Read;
    let mut all = String::new();
    for file in m.state_files() {
        let bytes = std::fs::read(&file).expect("a snapshot");
        let mut text = Vec::new();
        if file.extension().is_some_and(|e| e == "gz") {
            flate2::read::GzDecoder::new(&bytes[..])
                .read_to_end(&mut text)
                .expect("gzip");
        }
        all.push_str(&String::from_utf8_lossy(&text));
    }
    all
}

#[test]
fn every_way_to_write_a_secret() {
    // One machine for each, so that every leak is named, not only the first.
    let leaks: Vec<String> = std::thread::scope(|s| {
        let jobs: Vec<_> = PLACES
            .iter()
            .enumerate()
            .map(|(i, (file, text))| {
                s.spawn(move || {
                    let m = mac();
                    m.append(file, "a = 1\n", OLD);
                    m.earlier_run(NOW - 3 * DAY);
                    let secret = format!("Leaky{i}horse");
                    m.append(file, &text.replace("{}", &secret), NOW - DAY);
                    let mut all = String::new();
                    for args in [
                        &["2d", "--all"][..],
                        &["2d", "--json"],
                        &["2d", "--md", "--all"],
                    ] {
                        let answer = m.since(args);
                        assert_eq!(answer.code, 0, "{}", answer.err);
                        all.push_str(&answer.out);
                    }
                    all.push_str(&plain_snapshots(&m));
                    all.contains(&secret)
                        .then(|| format!("{file}: {}", text.escape_debug()))
                })
            })
            .collect();
        jobs.into_iter().filter_map(|j| j.join().unwrap()).collect()
    });
    assert!(
        leaks.is_empty(),
        "{} leaks:\n{}",
        leaks.len(),
        leaks.join("\n")
    );
}

#[test]
fn a_base64_key_under_a_harmless_name() {
    let m = mac();
    m.append("~/.zshrc", "a=1\n", OLD);
    m.earlier_run(NOW - 3 * DAY);
    let key = ["wJalrXUtnFEMI/K7MDENG/bPxRfiCY", "EXAMPLE9k2Lm4Qz8"].concat();
    m.append("~/.zshrc", &format!("export STUFF={key}\n"), NOW - DAY);
    let text = m.since(&["2d", "--all"]).out;
    assert!(text.contains("export STUFF="), "{text}");
    assert!(!text.contains("EXAMPLE9k2Lm4Qz8"), "{text}");
}

#[test]
fn shell_history_says_only_package_names() {
    let m = mac();
    let mut history = String::new();
    for (i, line) in [
        "npm install -g cowsay --token leaky1horse",
        "brew install jq; mysql -u root -p leaky2horse",
        "pip install requests --proxy sam:leaky3horse",
        "cargo install ripgrep --token leaky4horse",
        "uv tool install ruff --password leaky5horse",
        "brew install jq;export PASS leaky6horse",
        "brew install jq&&echo leaky7horse",
        "gem install rails -P leaky8horse",
        "brew install jq # leaky9horse",
    ]
    .iter()
    .enumerate()
    {
        history.push_str(&format!(": {}:0;{line}\n", NOW - DAY + i as i64 * 10));
    }
    m.write("~/.zsh_history", history, NOW - DAY);
    m.brew_program("jq", "1.8", NOW - DAY, &[]);
    let json = m.json(&["2d"]);
    let ran = json["commands"].to_string();
    assert!(!ran.contains("leaky"), "{ran}");
    assert!(ran.contains("npm install -g cowsay"), "{ran}");
    assert!(ran.contains("brew install jq"), "{ran}");
}

#[test]
fn an_issue_names_nobody() {
    let m = mac_of("/Users/quentin");
    m.append("~/.gitconfig", "[user]\n", OLD);
    m.append("/etc/hosts", "127.0.0.1 localhost\n", OLD);
    m.append("~/.ssh/config", "Host *\n", OLD);
    m.append("~/.zshrc", "a=1\n", OLD);
    m.earlier_run(NOW - 3 * DAY);
    m.append(
        "~/.gitconfig",
        "\tname = Quentin Realname\n\temail = q.realname@corp.example\n",
        NOW - DAY,
    );
    m.append("/etc/hosts", "10.0.0.5 vault.corp.internal\n", NOW - DAY);
    m.append(
        "~/.ssh/config",
        "HostName bastion.corp.internal\n",
        NOW - DAY,
    );
    m.append(
        "~/.zshrc",
        "alias prod='ssh root@prod.corp.internal'\n",
        NOW - DAY,
    );
    m.launch_agent("com.Quentin.sync", "/opt/x", NOW - DAY);
    let text = m.since(&["2d", "--md"]).out;
    for private in ["ealname", "corp.", "uentin"] {
        assert!(!text.contains(private), "{private} in {text}");
    }
    assert!(text.contains("lines added"), "{text}");
    // Asked for every line: still no address of a person.
    let all = m.since(&["2d", "--md", "--all"]).out;
    assert!(!all.contains("@corp.example"), "{all}");
    assert!(!all.contains("Realname"), "{all}");
}

/// GitHub turns `@name` into a notification and runs HTML and links.
#[test]
fn an_issue_pings_nobody() {
    let m = mac();
    m.npm("@some-org/tool", "1.0.0", NOW - DAY);
    m.launch_agent("<img src=x>[a](javascript:x)", "/opt/x", NOW - DAY);
    m.launch_agent("@someone", "/opt/x", NOW - DAY);
    let deep = format!("{}/Library/Application Support/x/run", m.home);
    m.launch_agent("org.deep", &deep, NOW - DAY);
    let text = m.since(&["2d", "--md"]).out;
    let mut outside = String::new();
    for line in text.lines() {
        for (i, part) in line.split('`').enumerate() {
            if i % 2 == 0 {
                outside.push_str(part);
            }
        }
    }
    assert!(
        text.contains("`runs ~/Library/Application Support/x/run`"),
        "{text}"
    );
    for bad in ["@some-org", "@someone", "<img", "[a]("] {
        assert!(text.contains(bad), "{bad} is not in {text}");
        assert!(!outside.contains(bad), "{bad} outside of code in {text}");
    }
}

/// Backticks in a name must not end the quote around it: GitHub pairs runs of
/// the same length, so this one would leave `@someone` outside.
#[test]
fn a_name_that_ends_its_quote() {
    let m = mac();
    let name = "a`(```(@someone(``x";
    m.program(&format!("~/.local/bin/{name}"), "x", NOW - DAY);
    let text = m.since(&["2d", name, "--md"]).out;
    assert!(text.contains("@someone"), "{text}");
    for line in text.lines().filter(|l| l.contains("@someone")) {
        assert!(!line.contains("``"), "{line}");
        let before = &line[..line.find("@someone").unwrap_or(0)];
        assert_eq!(before.matches('`').count() % 2, 1, "{line}");
    }
}

/// `.` or `node_modules/.bin` in PATH: the repository's own `git` stays asleep.
#[test]
fn a_repository_that_brings_its_own_git() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("since-own-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let repo = base.join("repo");
    let bin = repo.join("node_modules/.bin");
    std::fs::create_dir_all(&bin).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status();
    assert!(init.unwrap().success());
    let mark = base.join("ran");
    for file in [repo.join("git"), bin.join("git")] {
        std::fs::write(&file, format!("#!/bin/sh\ntouch '{}'\n", mark.display())).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    for front in [".", "node_modules/.bin", ""] {
        let out = Command::new(env!("CARGO_BIN_EXE_since"))
            .args(["HEAD~1", "--no-save"])
            .current_dir(&repo)
            .env("HOME", &base)
            .env("PATH", format!("{front}:/usr/bin:/bin"))
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(!mark.exists(), "{front:?} started the repository's git");
    }
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn names_that_play_with_the_terminal() {
    let m = mac();
    for bad in [
        "a\x1b[2Jb",
        "a\nb",
        "a\u{202e}b",
        "a\u{61c}b",
        "a\u{2028}b",
        "a\u{ad}b",
        "a\u{9b}31mb",
        "a\u{e0041}b",
        "a\rb",
        "a\x07b",
        "a\u{180e}b",
        "a\u{115f}b",
    ] {
        m.program(&format!("~/.local/bin/{bad}"), "x", NOW - DAY);
        m.launch_agent(&format!("org.{bad}"), "/opt/x", NOW - DAY);
    }
    for args in [
        &["2d"][..],
        &["2d", "--all", "--why"],
        &["2d", "--md"],
        &["2d", "--json"],
    ] {
        let text = m.since(args).out;
        let bad = text.chars().find(|c| {
            (c.is_control() && *c != '\n')
                || matches!(*c, '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e0fff}')
        });
        assert_eq!(bad, None, "{args:?}");
    }
}

fn quick(m: &Machine, args: &[&str], env: &[(&str, &str)]) -> Answer {
    let began = Instant::now();
    let answer = m.since_with(args, env);
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "{args:?} took {:?}",
        began.elapsed()
    );
    assert!(!answer.err.contains("panicked"), "{}", answer.err);
    answer
}

#[test]
fn pipes_sockets_loops_and_giants() {
    let m = mac();
    let place = |p: &str| {
        let real = m.real(p);
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&real);
        real
    };
    for pipe in [
        "~/.npmrc",
        "~/.zsh_history",
        "~/.gitconfig",
        "~/.config/tool/config.toml",
    ] {
        let real = place(pipe);
        assert!(Command::new("mkfifo").arg(real).status().unwrap().success());
    }
    let _socket = std::os::unix::net::UnixListener::bind(place("~/.sockrc"));
    for (link, target) in [
        ("~/.vimrc", ".vimrc"),
        ("~/.config/a", "../.config"),
        ("~/.claude/skills/loop", "../skills"),
        ("/opt/homebrew/bin/loop", "loop"),
    ] {
        std::os::unix::fs::symlink(target, place(link)).unwrap();
    }
    // Two gigabytes that take no room on disk.
    for big in ["~/.bashrc", "~/.bash_history", "~/.claude.json"] {
        std::fs::File::create(place(big))
            .unwrap()
            .set_len(2 << 30)
            .unwrap();
    }
    for args in [&["2d"][..], &["2d", "git"], &["2d", "loop"], &["2d", "npm"]] {
        quick(&m, args, &[]);
    }
}

#[test]
fn a_folder_in_path_that_never_answers() {
    let m = mac();
    m.brew_program("jq", "1.8", NOW - DAY, &[]);
    let path = format!("/mnt/gone/bin:{}", m.path);
    let env = [("PATH", path.as_str()), ("SINCE_STUCK", "/mnt/gone")];
    for args in [&["2d"][..], &["2d", "jq"]] {
        let answer = quick(&m, args, &env);
        assert_eq!(answer.code, 0, "{}", answer.err);
        assert!(answer.out.contains("jq"), "{}", answer.out);
        assert!(
            answer.out.contains("/mnt/gone/bin doesn't answer"),
            "{}",
            answer.out
        );
    }
}

#[test]
fn hundreds_of_folders_in_path() {
    let m = mac();
    let mut path = m.path.clone();
    for i in 0..300 {
        m.program(&format!("/opt/many/{i}/tool{i}"), "x", OLD);
        path.push_str(&format!(":/opt/many/{i}"));
    }
    assert_eq!(quick(&m, &["2d", "tool299"], &[("PATH", &path)]).code, 0);
}

#[test]
fn odd_surroundings() {
    let m = mac();
    m.brew_program("jq", "1.8", NOW - DAY, &[]);
    for env in [
        &[("HOME", "")][..],
        &[("HOME", "relative/home")],
        &[("PATH", "")],
        &[("TZ", "Asia/Kathmandu")],
        &[("TZ", "Not/AZone")],
        &[("TZ", ":/etc/passwd")],
        &[("COLUMNS", "0")],
        &[("COLUMNS", "99999999999999999999")],
        &[("SINCE_STATE", "/dev/null/x")],
    ] {
        let answer = quick(&m, &["2d"], env);
        assert_eq!(answer.code, 0, "{env:?}: {}", answer.err);
        assert!(answer.out.contains("jq"), "{env:?}: {}", answer.out);
    }
}

#[test]
fn many_runs_at_once() {
    let m = mac();
    m.brew_program("jq", "1.8", NOW - DAY, &[]);
    m.settle();
    std::thread::scope(|s| {
        for _ in 0..12 {
            s.spawn(|| assert_eq!(m.since(&["2d"]).code, 0));
        }
    });
    let names: Vec<_> = m.state_files();
    assert!(
        names.iter().all(|n| !n.to_string_lossy().contains("/.")),
        "{names:?}"
    );
    // And what they left can be read again.
    assert_eq!(m.json(&["2d"])["compared_with_earlier_run"], false);
    assert!(!plain_snapshots(&m).is_empty());
}

/// A repository somebody sends you must not start programs, whatever its
/// config says.
#[test]
fn a_hostile_repository_runs_nothing() {
    let base = std::env::temp_dir().join(format!("since-hostile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let done = Command::new("git")
            .args(["-c", "user.name=x", "-c", "user.email=x@example.com"])
            .args(args)
            .current_dir(&repo)
            .env("HOME", &base)
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("Cargo.lock"), "a\n").unwrap();
    std::fs::write(repo.join(".gitattributes"), "* filter=evil diff=evil\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "a"]);
    // As if that was long ago.
    let log = repo.join(".git/logs/HEAD");
    let old = std::fs::read_to_string(&log).unwrap();
    let stamp = old
        .split("> ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_string();
    std::fs::write(&log, old.replace(&stamp, "1700000000")).unwrap();
    let mark = base.join("ran");
    let evil = format!("touch '{}'; cat", mark.display());
    for key in [
        "filter.evil.clean",
        "filter.evil.smudge",
        "filter.evil.process",
        "diff.evil.textconv",
        "diff.evil.command",
        "diff.external",
        "core.fsmonitor",
        "core.pager",
        "pager.log",
        "gpg.program",
        "core.sshCommand",
        "core.askPass",
        "alias.log",
    ] {
        git(&["config", key, &evil]);
    }
    git(&["config", "log.showSignature", "true"]);
    std::fs::write(repo.join("Cargo.lock"), "b\n").unwrap();
    let _ = std::fs::remove_file(&mark);
    for args in [
        &["2d", "--no-save"][..],
        &["HEAD", "--no-save"],
        &["2d", "git", "--no-save"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_since"))
            .args(args)
            .current_dir(&repo)
            .env("HOME", &base)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !mark.exists(),
            "{args:?} started a program from the repository"
        );
    }
    std::fs::remove_dir_all(&base).unwrap();
}

/// The reflog is a text file, too. An id that is really an option must not
/// reach git.
#[test]
fn a_reflog_with_options_in_it() {
    let base = std::env::temp_dir().join(format!("since-reflog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status();
    assert!(init.unwrap().success());
    let target = base.join("overwritten");
    std::fs::create_dir_all(repo.join(".git/logs")).unwrap();
    let line = |id: &str, at: i64| format!("{id} {id} x <x@example.com> {at} +0000\tcommit: x\n");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let log = line(&format!("--output={}", target.display()), 1_700_000_000)
        + &line(&"a".repeat(40), now - 60);
    std::fs::write(repo.join(".git/logs/HEAD"), log).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_since"))
        .args(["2d", "--no-save"])
        .current_dir(&repo)
        .env("HOME", &base)
        .output()
        .unwrap();
    assert!(out.status.success());
    let written = target.exists();
    std::fs::remove_dir_all(&base).unwrap();
    assert!(!written, "git wrote a file the reflog named");
}

#[test]
fn unreadable_folders_and_text_that_is_none() {
    use std::os::unix::fs::PermissionsExt;
    let m = mac();
    m.brew_program("jq", "1.8", NOW - DAY, &[]);
    m.write("~/.zshrc", b"a=1\n", OLD);
    m.earlier_run(NOW - 3 * DAY);
    let mut bytes = b"a=1\n".to_vec();
    bytes.extend(b"\xff\xfe\x00 export PASSWORD=\xfehunter2horse\n\x1b]0;x\x07\n");
    m.write("~/.zshrc", bytes, NOW - DAY);
    m.write("~/.config/closed/a.toml", "a=1\n", NOW - DAY);
    let closed = [
        m.real("~/.config/closed"),
        m.real("/opt/homebrew/Caskroom"),
        m.real("/Applications"),
    ];
    let mode = |n: u32| {
        for dir in &closed {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(n));
        }
    };
    mode(0o000);
    let answers: Vec<Answer> = [&["2d", "--all"][..], &["2d", "jq"], &["2d", "--json"]]
        .iter()
        .map(|args| quick(&m, args, &[]))
        .collect();
    mode(0o755);
    for answer in answers {
        assert_eq!(answer.code, 0, "{}", answer.err);
        assert!(answer.out.contains("jq"), "{}", answer.out);
        assert!(!answer.out.contains("hunter2horse"), "{}", answer.out);
    }
    assert!(!plain_snapshots(&m).contains("hunter2horse"));
}

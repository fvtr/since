//! Secrets, broken files, narrow windows, hundreds of changes, odd homes.
#![cfg(unix)]

mod machine;

use machine::*;

/// Values that must never be printed or stored, in the places people put them.
const SECRETS: &[(&str, &str, &str)] = &[
    (
        "~/.zshrc",
        "export OPENAI_API_KEY=sk-{}\n",
        "leakone11111111111111",
    ),
    ("~/.zshrc", "export DB_PASSWORD='{}'\n", "leaktwo2"),
    (
        "~/.zshrc",
        "alias db='mysql --password={} -h db'\n",
        "leakthree3",
    ),
    (
        "~/.zshrc",
        "export URL=https://sam:{}@db.example/x\n",
        "leakfour4",
    ),
    (
        "~/.zshrc",
        "curl -H 'Authorization: Bearer {}' x\n",
        "leakfive5",
    ),
    (
        "~/.gitconfig",
        "[http]\n\textraHeader = AUTHORIZATION: basic {}\n",
        "leaksix6",
    ),
    (
        "~/.npmrc",
        "//registry.example/:_authToken={}\n",
        "leakseven7",
    ),
    ("~/.config/starship.toml", "token = \"{}\"\n", "leakeight8"),
    (
        "~/.config/starship.toml",
        "[[a]]\nclient_secret = \"\"\"\n{}\n\"\"\"\n",
        "leaknine9",
    ),
    (
        "~/.cargo/config.toml",
        "[registry]\ntoken = \"{}\"\n",
        "leakten10",
    ),
    ("~/.ssh/config", "# password: {}\n", "leakeleven11"),
    (
        "~/.claude/settings.json",
        "{\"env\": {\"ANTHROPIC_AUTH_TOKEN\": \"{}\"}}\n",
        "leaktwelve12",
    ),
    ("~/.zshrc", "export AWS=AKIA{}\n", "LEAKTHIRTEEN1313"),
    (
        "~/.zshrc",
        "export GH=ghp_{}\n",
        "leakfourteen1414leakfourteen1414aaaa",
    ),
];

#[test]
fn secrets_are_in_no_output_and_no_snapshot() {
    let m = mac();
    // Known before with one secret, now with another: both lines are "changed".
    for (file, line, value) in SECRETS {
        m.append(file, &line.replace("{}", &format!("{value}old")), OLD);
    }
    m.write(
        "~/.claude.json",
        r#"{"mcpServers": {"db": {"command": "npx", "args": ["db", "--token", "leakmcp1"], "env": {"KEY": "leakmcp2"}}}}"#,
        OLD,
    );
    m.earlier_run(NOW - 3 * DAY);
    for (file, line, value) in SECRETS {
        m.append(file, &line.replace("{}", value), NOW - DAY);
    }
    m.write(
        "~/.claude.json",
        r#"{"mcpServers": {"db": {"command": "npx", "args": ["db", "--token", "leakmcp3"], "env": {"KEY": "leakmcp4"}}, "web": {"command": "/x/web --api-key leakmcp5"}}}"#,
        NOW - DAY,
    );
    m.launch_agent("org.example.x", "/opt/x --password=leakagent1", NOW - DAY);
    m.write(
        "~/.zsh_history",
        format!(
            ": {}:0;brew install x --token=leakhist1\n: {}:0;npm install -g https://sam:leakhist2@x.example/a.tgz\n",
            NOW - DAY,
            NOW - DAY + 60
        ),
        NOW - DAY,
    );
    for args in [
        &["2d"][..],
        &["2d", "--all"],
        &["2d", "--why", "--all"],
        &["2d", "--json"],
        &["2d", "--md", "--all"],
        &["2d", "git"],
        &["2d", "git", "--json"],
        &["2d", "zsh", "--md", "--all"],
    ] {
        let answer = m.since(args);
        assert_eq!(answer.code, 0, "{}", answer.err);
        let lower = answer.out.to_lowercase();
        if let Some(at) = lower.find("leak") {
            let line = answer.out[..at].rfind('\n').unwrap_or(0);
            panic!(
                "{args:?} leaks: {}",
                &answer.out[line..(at + 40).min(answer.out.len())]
            );
        }
    }
    let text = m.since(&["2d", "--all"]).out;
    assert!(
        text.contains("lines added"),
        "the test looks at real lines\n{text}"
    );
    let mut seen = 0;
    for file in m.state_files() {
        let mut bytes = std::fs::read(&file).expect("a snapshot");
        if file.extension().is_some_and(|e| e == "gz") {
            use std::io::Read;
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(&bytes[..])
                .read_to_end(&mut plain)
                .expect("gzip");
            bytes = plain;
            seen += 1;
        }
        let text = String::from_utf8_lossy(&bytes).to_lowercase();
        assert!(!text.contains("leak"), "{} holds a secret", file.display());
    }
    assert!(seen >= 2, "looked at {seen} snapshots");
}

#[test]
fn markdown_has_no_home_folder_and_no_name() {
    let m = mac_of("/Users/quentin");
    m.append("~/.zshrc", "source /Users/quentin/.cargo/env\n", NOW - DAY);
    m.launch_agent("com.quentin.sync", "/Users/quentin/bin/sync", NOW - DAY);
    m.program("~/.local/bin/quentin-tool", "x", NOW - DAY);
    for args in [&["2d", "--md", "--all"][..], &["2d", "zsh", "--md"]] {
        let text = m.since(args).out;
        assert!(!text.to_lowercase().contains("quentin"), "{text}");
        assert!(text.contains("| when | what |"), "{text}");
    }
}

/// As many changes as a big `brew upgrade` and a system upgrade make.
fn busy() -> Machine {
    let m = mac();
    m.earlier_run(NOW - 3 * DAY);
    for i in 0..300 {
        m.brew_library(
            &format!("library-with-a-long-name-{i}"),
            "1.2.3",
            NOW - DAY + i,
            &[],
        );
    }
    for i in 0..100 {
        m.npm(
            &format!("@some-organisation/package-{i}"),
            "10.20.30-beta.4",
            NOW - DAY + i,
        );
    }
    for i in 0..100 {
        m.write(
            &format!("~/.config/tool{i}/config.toml"),
            "a = 1\n",
            NOW - DAY + i,
        );
    }
    m.launch_agent(
        "com.example.an-exceptionally-long-label-for-a-launch-agent-that-never-ends",
        "/Applications/An App With A Long Name.app/Contents/Library/helper",
        NOW - DAY,
    );
    m.append(
        "~/.zshrc",
        &format!("export X={}\n", "word ".repeat(60)),
        NOW - DAY,
    );
    m
}

#[test]
fn five_hundred_changes_fit_the_screen() {
    let m = busy();
    let force = [("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")];
    for columns in ["80", "50", "100"] {
        let env = [force[0], force[1], ("COLUMNS", columns)];
        for args in [
            &["2d"][..],
            &["2d", "--all"],
            &["2d", "ffmpeg"],
            &["2d", "--why", "--all"],
            &["2d", "npm"],
        ] {
            let answer = m.since_with(args, &env);
            let limit: usize = columns.parse().unwrap();
            let long = answer
                .out
                .lines()
                .find(|l| since::output::width(l) > limit && !l.trim_start().starts_with("from "));
            assert_eq!(long, None, "{args:?} at {columns}");
            assert_eq!(answer.code, 0);
        }
    }
    let text = m.since_with(&["2d"], &force).out;
    assert!(
        text.lines().count() < 45,
        "{} lines\n{text}",
        text.lines().count()
    );
    assert!(text.contains("502 changes since"), "{text}");
    let all = m.since(&["2d", "--all"]).out;
    assert!(all.contains("library-with-a-long-name-299"));
}

#[test]
fn odd_homes_and_languages() {
    for home in [
        "/Users/sam o'neil",
        "/Users/Зоя",
        "/Users/名前",
        "/Users/a b\"c$d",
    ] {
        let m = mac_of(home);
        m.append("~/.zshrc", "export PATH=\"$HOME/bin:$PATH\"\n", NOW - DAY);
        m.program("~/.local/bin/größe", "x", NOW - DAY);
        let got = m.changes(&["2d"]);
        assert_eq!(
            got,
            ["command größe ? -> ?", "config ~/.zshrc ? -> ?"],
            "{home}"
        );
        for (name, value) in [
            ("LANG", "de_DE.ISO8859-1"),
            ("LANG", "C"),
            ("LC_ALL", "ja_JP.UTF-8"),
        ] {
            let answer = m.since_with(&["2d", "zsh"], &[(name, value), ("CLICOLOR_FORCE", "1")]);
            assert_eq!(answer.code, 0, "{}", answer.err);
            assert!(answer.out.contains(".zshrc"));
        }
    }
}

#[test]
fn color_only_where_it_is_wanted() {
    let m = mac();
    m.append("~/.zshrc", "x\n", NOW - DAY);
    assert!(!m.since(&["2d"]).out.contains('\x1b'), "a pipe stays plain");
    let on = m.since_with(&["2d"], &[("CLICOLOR_FORCE", "1")]).out;
    assert!(on.contains('\x1b'));
    let off = m
        .since_with(&["2d"], &[("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")])
        .out;
    assert!(!off.contains('\x1b'));
}

#[test]
fn a_clock_that_was_set_back() {
    let mut m = mac();
    // Remembered "tomorrow", and a file from next week.
    m.earlier_run(NOW + 2 * DAY);
    m.append("~/.zshrc", "x\n", NOW + 7 * DAY);
    m.brew_library("x265", "4.2", NOW + DAY, &[]);
    for args in [&["2d"][..], &["2d", "ffmpeg"], &["2d", "--json"]] {
        let answer = m.since(args);
        assert_eq!(answer.code, 0, "{}", answer.err);
        assert!(!answer.err.contains("panicked"), "{}", answer.err);
    }
    // 1970, the clock of a computer with an empty battery.
    m.now = 1000;
    assert_eq!(m.since(&["2d"]).code, 0);
    assert_eq!(m.since(&["yesterday", "ffmpeg"]).code, 0);
}

#[test]
fn questions_that_make_no_sense() {
    let m = mac();
    for (args, expected) in [
        (
            &["blorp"][..],
            "is not a time, a file, a commit or a command",
        ),
        (&["yesterday", "blorp"], "no command called blorp"),
        (&["2099-01-01"], "in the future"),
        (&["./nothing.log"], "doesn't exist"),
        (&["2d", "ffmpeg", "jq"], "one command at a time"),
        (&["--blorp"], "unknown option --blorp"),
    ] {
        let answer = m.since(args);
        assert_eq!(answer.code, 2, "{args:?}: {}", answer.out);
        assert!(answer.err.contains(expected), "{args:?}: {}", answer.err);
        assert_eq!(answer.out, "", "{args:?}");
    }
    assert!(m.since(&["blorp"]).err.lines().count() > 1);
    // A file is a moment.
    m.write("~/last good.log", "ok", NOW - 5 * HOUR);
    m.append("~/.zshrc", "x\n", NOW - DAY);
    assert_eq!(m.changes(&["./last good.log"]), [""; 0]);
    m.write("~/last good.log", "ok", NOW - 2 * DAY);
    assert_eq!(m.changes(&["./last good.log"]).len(), 1);
}

#[test]
fn forget_deletes_what_was_remembered() {
    let m = mac();
    m.since(&["2d"]);
    assert!(!m.state_files().is_empty());
    let answer = m.since(&["--forget"]);
    assert!(answer.out.contains("Deleted 1 snapshot"), "{}", answer.out);
    assert_eq!(m.state_files(), Vec::<std::path::PathBuf>::new());
    m.since(&["2d", "--no-save"]);
    assert_eq!(m.state_files(), Vec::<std::path::PathBuf>::new());
}

/// Damages every file of the machine in turn and all at once.
fn damaged(m: &Machine, seed: u64) {
    let mut random = seed;
    let mut next = |n: usize| -> usize {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        usize::try_from(random % (n.max(1) as u64)).unwrap()
    };
    for file in m.files() {
        let Ok(mut bytes) = std::fs::read(&file) else {
            continue;
        };
        let time = std::fs::metadata(&file).and_then(|f| f.modified()).unwrap();
        match next(6) {
            0 => bytes.truncate(next(bytes.len() + 1)),
            1 => {
                for _ in 0..4 {
                    let at = next(bytes.len());
                    if let Some(b) = bytes.get_mut(at) {
                        *b = u8::try_from(next(256)).unwrap();
                    }
                }
            }
            2 => bytes = vec![0xff; 40],
            3 => bytes = b"[[[[{{{{\"a\":".repeat(300),
            4 => {
                let at = next(bytes.len() + 1);
                bytes.splice(at..at, "é\u{0}\r\n999999999999999999999 ".bytes());
            }
            _ => continue,
        }
        std::fs::write(&file, bytes).unwrap();
        let handle = std::fs::File::options().write(true).open(&file).unwrap();
        handle.set_modified(time).unwrap();
    }
}

fn survive(make: fn() -> Machine, seeds: std::ops::Range<u64>) {
    for seed in seeds {
        let m = make();
        m.earlier_run(NOW - 95 * DAY);
        damaged(&m, seed * 7919 + 1);
        for args in [
            &["100d", "--all"][..],
            &["100d", "ffmpeg"],
            &["100d", "node", "--json"],
        ] {
            let answer = m.since(args);
            assert!(
                matches!(answer.code, 0 | 2) && !answer.err.contains("panicked"),
                "seed {seed} {args:?}: {} {}",
                answer.code,
                answer.err
            );
            assert!(
                !answer.out.contains("a bug in since"),
                "seed {seed}: {}",
                answer.out
            );
        }
    }
}

#[test]
fn broken_files_on_a_mac() {
    survive(mac, 0..12);
}

#[test]
fn more_broken_files_on_a_mac() {
    survive(mac, 12..24);
}

#[test]
fn broken_files_on_linux() {
    survive(linux, 24..36);
}

#[test]
fn more_broken_files_on_linux() {
    survive(linux, 36..48);
}

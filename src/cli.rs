//! The command line: `since [when] [command] [flags]`.

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ctx::{Ctx, Os};
use crate::merge::{self, Changes};
use crate::output::{self, Style};
use crate::sources::path::{boot_time, find};
use crate::sources::{self, project};
use crate::{snapshot, trace, when};

pub const HELP: &str = "\
since - what changed on this computer, and what it could have broken

  since                          everything since yesterday
  since 2h                       or 20m, 3d, monday, \"last friday\", 9am, boot
  since dec 24 14:00             or 2026-12-24
  since HEAD~3                   since that commit (inside a git repository)
  since ./last-good.log          since that file was written
  since yesterday ffmpeg         only what could have affected ffmpeg

  --all        fold nothing, show every changed line
  --why        say where every line comes from
  --json       for scripts
  --md         to paste into an issue: no home folder, user name or e-mail, and
               lines of config files only with --all
  --no-save    don't remember this run
  --forget     delete everything remembered
  --version    print the version

Reads what is already on this machine: package receipts and logs, installer
history, dates of apps and configs. Writes nothing but a small snapshot, so the
next run can also show old versions and changed lines. Never uses the network,
never needs sudo.
";

#[derive(Default, Debug, PartialEq)]
struct Options {
    words: Vec<String>,
    all: bool,
    why: bool,
    json: bool,
    markdown: bool,
    no_save: bool,
    forget: bool,
    timings: bool,
}

/// What the words on the command line mean.
#[derive(Debug, PartialEq)]
struct Question {
    start: i64,
    command: Option<String>,
}

pub fn run(args: Vec<String>) -> i32 {
    let options = match parse_flags(args) {
        Ok(Some(options)) => options,
        Ok(None) => return 0,
        Err(message) => return fail(&message),
    };
    let began = Instant::now();
    std::thread::spawn(|| {
        std::thread::sleep(LONGEST);
        eprintln!(
            "since: no answer after {} s, a disk may be stuck",
            LONGEST.as_secs()
        );
        std::process::exit(1);
    });
    let mut ctx = Ctx::from_env();
    let folder = snapshot::folder(&ctx);
    if options.forget {
        return match snapshot::forget(&folder) {
            Ok(0) => say("  Nothing was remembered.\n"),
            Ok(n) => say(&format!("  Deleted {n} snapshots.\n")),
            Err(e) => fail(&format!("couldn't delete {}: {e}", folder.display())),
        };
    }
    let question = match question(&ctx, &options.words) {
        Ok(q) => q,
        Err(message) => return fail(&message),
    };
    ctx.start = question.start;
    let ctx = Arc::new(ctx);

    // The trace and the sources don't need each other.
    let tracing = question.command.clone().map(|name| {
        let ctx = Arc::clone(&ctx);
        std::thread::spawn(move || trace::trace(&ctx, &name))
    });
    let (reports, slow) = sources::run_all(&ctx);
    if options.timings {
        let mut times: Vec<(Duration, &str)> = reports.iter().map(|r| (r.took, r.name)).collect();
        times.sort();
        for (took, name) in times {
            eprintln!("{:>7.1} ms  {name}", took.as_secs_f64() * 1000.0);
        }
    }
    let salt = snapshot::salt(&folder);
    let past = snapshot::past(&folder, ctx.start, ctx.now);
    let now = merge::remember(&ctx, &reports, &salt);
    let looked = looked(&now);
    let system = system(&ctx, &now);
    let mut changes = merge::merge(&ctx, reports, &past, &now);
    changes.notes.extend(slow);
    for dir in &ctx.silent {
        changes.notes.push(format!(
            "PATH: {} doesn't answer, left out.",
            ctx.short(dir)
        ));
    }
    if past.is_empty() && !options.no_save {
        changes.notes.push(
            "First run: from the next one on, more old versions and changed lines are known."
                .into(),
        );
    }
    if !options.no_save {
        if let Err(e) = snapshot::save(&folder, &salt, now) {
            changes
                .notes
                .push(format!("This run couldn't be remembered: {e}"));
        }
    }

    let style = style(&ctx, &options);
    let traced = match (
        tracing.map(std::thread::JoinHandle::join),
        &question.command,
    ) {
        (Some(Ok(Some(t))), _) => Some(t),
        (Some(_), Some(name)) => return fail(&no_command(name)),
        _ => None,
    };
    let text = if let Some(traced) = traced {
        let events = std::mem::take(&mut changes.events);
        let answer = trace::answer(&ctx, &traced, events);
        if options.json {
            output::json(&ctx, &changes, Some((&traced, &answer)))
        } else if options.markdown {
            output::markdown(
                &ctx,
                &changes,
                Some((&traced, &answer)),
                &system,
                options.all,
            )
        } else {
            output::command_text(&ctx, style, &traced, &answer, &changes)
        }
    } else {
        whole(&ctx, &options, style, &changes, &looked, &system)
    };
    if options.timings {
        eprintln!("{:>7.1} ms  all", began.elapsed().as_secs_f64() * 1000.0);
    }
    say(&text)
}

fn whole(
    ctx: &Ctx,
    options: &Options,
    style: Style,
    changes: &Changes,
    looked: &str,
    system: &str,
) -> String {
    if options.json {
        output::json(ctx, changes, None)
    } else if options.markdown {
        output::markdown(ctx, changes, None, system, options.all)
    } else {
        output::text(ctx, style, changes, looked)
    }
}

/// Every source has its own limit; this is for a home folder that hangs.
const LONGEST: Duration = Duration::from_secs(30);

/// `since yesterday | head` closes the pipe early; that is not an error.
fn say(text: &str) -> i32 {
    use std::io::Write;
    let _ = std::io::stdout().write_all(text.as_bytes());
    0
}

fn fail(message: &str) -> i32 {
    // Line by line: cleaning takes line breaks out, too.
    let lines: Vec<String> = message.lines().map(output::clean).collect();
    eprintln!("since: {}", lines.join("\n"));
    2
}

fn parse_flags(args: Vec<String>) -> Result<Option<Options>, String> {
    let mut options = Options::default();
    let mut plain = false;
    for arg in args {
        if plain || !arg.starts_with('-') || arg == "-" {
            options.words.push(arg);
            continue;
        }
        match arg.as_str() {
            "--" => plain = true,
            "--all" | "-a" => options.all = true,
            "--why" | "-w" => options.why = true,
            "--json" => options.json = true,
            "--md" | "--markdown" => options.markdown = true,
            "--no-save" => options.no_save = true,
            "--forget" => options.forget = true,
            "--timings" => options.timings = true,
            "--help" | "-h" => {
                say(HELP);
                return Ok(None);
            }
            "--version" | "-V" => {
                say(&format!("since {}\n", env!("CARGO_PKG_VERSION")));
                return Ok(None);
            }
            _ => return Err(format!("unknown option {arg}, see since --help")),
        }
    }
    if options.json && options.markdown {
        return Err("--json and --md at the same time?".into());
    }
    Ok(Some(options))
}

/// Finds the longest beginning of the words that is a time; what is left is a
/// command. `since ffmpeg` means since yesterday.
fn question(ctx: &Ctx, words: &[String]) -> Result<Question, String> {
    let now = ctx.zoned(ctx.now);
    let mut tokens: Vec<String> = Vec::new();
    for word in words {
        // "last friday" may come as one argument; a path with a space must not
        // be taken apart.
        if word.contains(char::is_whitespace) && !is_file(ctx, word) {
            tokens.extend(word.split_whitespace().map(str::to_string));
        } else {
            tokens.push(word.clone());
        }
    }
    let mut start = None;
    let mut used = 0;
    let mut trouble = None;
    for n in (1..=tokens.len()).rev() {
        let phrase = tokens[..n].join(" ");
        match when::parse(&phrase, &now) {
            Ok(at) => {
                start = Some(at.timestamp().as_second());
                used = n;
                break;
            }
            Err(e) if e.ends_with("in the future") => trouble = Some(e),
            Err(_) => {}
        }
    }
    if start.is_none() {
        if let Some(first) = tokens.first() {
            if let Some(at) = other_start(ctx, first)? {
                start = Some(at);
                used = 1;
            }
        }
    }
    let rest = &tokens[used..];
    if start.is_none() {
        if let Some(trouble) = trouble {
            return Err(trouble);
        }
    }
    let command = match rest {
        [] => None,
        [one] => Some(one.clone()),
        more if start.is_some() => {
            return Err(format!("one command at a time, not {}", more.join(" ")));
        }
        more => return Err(unknown(&more.join(" "))),
    };
    if let Some(name) = &command {
        let known = if name.contains(std::path::is_separator) {
            is_file(ctx, name)
        } else {
            !find(ctx, name).is_empty()
        };
        if !known {
            return Err(if start.is_some() {
                no_command(name)
            } else {
                unknown(name)
            });
        }
    }
    let yesterday = || {
        when::parse("yesterday", &now)
            .map(|z| z.timestamp().as_second())
            .unwrap_or(ctx.now - 86_400)
    };
    Ok(Question {
        start: start.unwrap_or_else(yesterday),
        command,
    })
}

fn no_command(name: &str) -> String {
    format!("no command called {name} in PATH (aliases and shell functions aren't seen)")
}

fn unknown(what: &str) -> String {
    let numbers: Vec<Option<u8>> = what.split('/').map(|n| n.parse().ok()).collect();
    if let [Some(1..=12), Some(1..=12), ..] = numbers[..] {
        return format!("\"{what}\" could be two different days, write it like dec 24");
    }
    format!(
        "\"{what}\" is not a time, a file, a commit or a command in PATH\n       (aliases and shell functions aren't seen)\n       try: since yesterday, since 2h, since \"last friday\", since yesterday ffmpeg"
    )
}

fn is_file(ctx: &Ctx, name: &str) -> bool {
    ctx.fs.stat(ctx.cwd.join(name)).is_some_and(|s| s.is_file)
}

/// `boot`, a file, a commit.
fn other_start(ctx: &Ctx, word: &str) -> Result<Option<i64>, String> {
    if matches!(word, "boot" | "reboot" | "restart") {
        return boot_time(ctx)
            .map(Some)
            .ok_or_else(|| "this system doesn't say when it started".into());
    }
    let looks_like_path = word.contains(std::path::is_separator);
    let path = ctx.cwd.join(word);
    // A bare name is a command first: `since node` next to a file called node.
    if looks_like_path || find(ctx, word).is_empty() {
        if let Some(stat) = ctx.fs.stat(&path) {
            // `since ./script.sh`: a time. `since yesterday ./script.sh`: a command.
            return Ok(Some(stat.written));
        }
        if looks_like_path && word.starts_with(['.', '/', '~']) {
            return Err(format!("{word} doesn't exist"));
        }
    }
    if ctx.live {
        if let Some((top, _)) = project::repository(ctx, &ctx.cwd) {
            let commit = format!("{word}^{{commit}}");
            let time = project::git(
                &top,
                &[
                    "log",
                    "-1",
                    "--format=%ct",
                    "--end-of-options",
                    &commit,
                    "--",
                ],
            );
            if let Some(at) = time.and_then(|t| t.trim().parse::<i64>().ok()) {
                // Since that commit: what came after it, not the commit itself.
                return Ok(Some(at.saturating_add(1)));
            }
        }
    }
    Ok(None)
}

fn style(ctx: &Ctx, options: &Options) -> Style {
    let out = std::io::stdout();
    let terminal = out.is_terminal();
    let forced = ctx.var("CLICOLOR_FORCE").is_some_and(|v| v != "0");
    let color = ctx.env.get("NO_COLOR").is_none_or(String::is_empty)
        && ctx.var("TERM") != Some("dumb")
        && (terminal && ansi_ready() || forced);
    let columns = ctx.var("COLUMNS").and_then(|c| c.parse().ok());
    let width = if terminal {
        terminal_width().or(columns).or(Some(80))
    } else {
        columns.filter(|_| forced || !ctx.live)
    };
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|n| ctx.var(n));
    let unicode = ctx.os == Os::Windows
        || locale.is_none_or(|l| {
            let l = l.to_lowercase();
            l.contains("utf-8") || l.contains("utf8")
        });
    Style {
        color,
        width: width.map(|w: usize| w.clamp(40, 160)),
        unicode,
        all: options.all,
        why: options.why,
    }
}

#[cfg(unix)]
fn ansi_ready() -> bool {
    true
}

#[cfg(unix)]
fn terminal_width() -> Option<usize> {
    // SAFETY: an all-zero winsize is valid, and the call only writes to it.
    let columns = unsafe {
        let mut size: libc::winsize = std::mem::zeroed();
        let ok = libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &raw mut size);
        (ok == 0).then_some(size.ws_col)
    }?;
    (columns > 0).then_some(usize::from(columns))
}

/// Old Windows consoles print escape codes as text unless asked not to.
#[cfg(windows)]
fn ansi_ready() -> bool {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        STD_OUTPUT_HANDLE,
    };
    // SAFETY: plain calls on this process's own output handle.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        GetConsoleMode(out, &raw mut mode) != 0
            && SetConsoleMode(out, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(windows)]
fn terminal_width() -> Option<usize> {
    use windows_sys::Win32::System::Console::{
        GetConsoleScreenBufferInfo, GetStdHandle, CONSOLE_SCREEN_BUFFER_INFO, STD_OUTPUT_HANDLE,
    };
    // SAFETY: an all-zero struct is valid, and the call only writes to it.
    unsafe {
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        let ok = GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &raw mut info);
        (ok != 0).then(|| usize::try_from(info.srWindow.Right - info.srWindow.Left + 1).ok())?
    }
}

/// "looked at 412 installed things and 31 configs"
fn looked(now: &snapshot::Snapshot) -> String {
    let etc = now.items.get("etc").map_or(0, BTreeMap::len);
    let things: usize = now.items.values().map(BTreeMap::len).sum();
    format!(
        "Looked at {} installed things and {} configs.",
        things - etc,
        now.files.len() + etc
    )
}

/// "macOS 26.6.2 arm64", for bug reports.
fn system(ctx: &Ctx, now: &snapshot::Snapshot) -> String {
    let arch = std::env::consts::ARCH;
    let version = |source: &str, id: &str| {
        now.items
            .get(source)?
            .get(id)
            .and_then(|t| t.version.clone())
    };
    match ctx.os {
        Os::Mac => format!(
            "macOS {} {arch}",
            version("macos", "macOS").unwrap_or_default()
        ),
        Os::Windows => format!(
            "Windows {} {arch}",
            version("windows", "Windows").unwrap_or_default()
        ),
        Os::Linux => {
            let release = ctx.fs.text("/etc/os-release").unwrap_or_default();
            let name = release
                .lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .unwrap_or("Linux")
                .trim_matches('"')
                .to_string();
            format!("{name} {arch}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_fits_one_screen() {
        assert!(HELP.lines().count() <= 26, "{}", HELP.lines().count());
        assert!(HELP.lines().all(|l| l.chars().count() <= 80));
    }

    #[test]
    fn flags() {
        let parse = |a: &[&str]| parse_flags(a.iter().map(ToString::to_string).collect());
        let got = parse(&["yesterday", "--json", "ffmpeg"]).unwrap().unwrap();
        assert!(got.json);
        assert_eq!(got.words, ["yesterday", "ffmpeg"]);
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["--json", "--md"]).is_err());
        assert_eq!(parse(&["--", "--odd"]).unwrap().unwrap().words, ["--odd"]);
    }
}

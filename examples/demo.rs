//! Draws the pictures for the README: builds the made-up Mac the tests use,
//! changes a few things on it, runs the real program there, and turns its real
//! output into SVG. Nothing is typed in by hand. See assets/render.sh.

#[cfg(unix)]
#[path = "../tests/machine/mod.rs"]
mod machine;

#[cfg(not(unix))]
fn main() {
    eprintln!("the demo machine needs symbolic links, run this on macOS or Linux");
}

#[cfg(unix)]
fn main() {
    use machine::{dylib, mac, DAY, HOUR, NOW};

    let out = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "assets".into()));
    let mut m = mac();
    m.path = m.path.replace(
        "/usr/local/bin",
        &format!("{}/.nvm/versions/node/v22.4.1/bin", m.home),
    );
    // This one came with nvm only.
    m.brew_remove("node", "26.3.0");
    for link in ["opt/node", "bin/node"] {
        m.remove(&format!("/opt/homebrew/{link}"));
    }
    m.earlier_run(NOW - 3 * DAY);

    // Wednesday, 14:02: `brew upgrade`. NOW is Thursday, 16:20.
    let brew = NOW - DAY - 2 * HOUR - 18 * 60;
    m.brew_program("node", "26.4.0", brew, &[&dylib("sqlite")]);
    for (name, old, new) in [
        ("dav1d", "1.5.2", "1.5.3"),
        ("harfbuzz", "12.2.0", "12.3.0"),
        ("libvpx", "1.15.2", "1.16.0"),
        ("sqlite", "3.51.1", "3.51.2"),
        ("x265", "4.1", "4.2"),
        ("zstd", "1.5.7", "1.5.8"),
    ] {
        m.brew_library(name, new, brew + 40, &[]);
        m.brew_remove(name, old);
    }
    m.append(
        "~/.zsh_history",
        &format!(": {}:0;brew upgrade\n", brew - 30),
        brew,
    );
    let morning = NOW - 6 * HOUR - 39 * 60;
    m.append(
        "~/.zshrc",
        "export PATH=\"$HOME/.bun/bin:$PATH\"\n",
        morning,
    );
    m.app("Paper Notes", "3.3", NOW - 4 * HOUR);
    m.extension("rust-lang.rust-analyzer", "0.4.2", NOW - 5 * HOUR);
    m.remove("~/.vscode/extensions/rust-lang.rust-analyzer-0.4.1");
    m.npm("typescript", "6.0.1", NOW - 3 * HOUR);

    for (file, args) in [
        ("since", &["yesterday"][..]),
        ("command", &["yesterday", "ffmpeg"]),
    ] {
        let mut args = args.to_vec();
        let typed = format!("since {}", args.join(" "));
        args.push("--no-save");
        let answer = m.since_with(&args, &[("CLICOLOR_FORCE", "1"), ("COLUMNS", "66")]);
        assert_eq!(answer.code, 0, "{}", answer.err);
        let path = out.join(format!("{file}.svg"));
        std::fs::write(&path, svg(&typed, &answer.out)).expect("write");
        println!("$ {typed}\n{}", answer.out);
    }
}

/// One `<text>` per piece of one colour, on a fixed grid, so every font lines up.
#[cfg(unix)]
fn svg(typed: &str, ansi: &str) -> String {
    use std::fmt::Write;
    const CELL: f64 = 8.43;
    const LINE: f64 = 20.0;
    let text = format!("\x1b[2m$\x1b[0m {typed}\n{}", ansi.trim_end());
    let height = text.lines().count() as f64 * LINE + 34.0;
    // Narrow, so that the text stays readable on a phone.
    let width = 66.0 * CELL + 28.0;
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.0}\" height=\"{height:.0}\" viewBox=\"0 0 {width:.0} {height:.0}\" role=\"img\">\n<title>{typed}</title>\n<style>text{{font:14px ui-monospace,SFMono-Regular,Menlo,Consolas,'DejaVu Sans Mono',monospace;white-space:pre;fill:#d7dae0}}.d{{fill:#7f8694}}.a{{fill:#6cc7d6}}.w{{fill:#e0b05c}}.b{{fill:#f4f5f7;font-weight:600}}</style>\n<rect width=\"100%\" height=\"100%\" rx=\"10\" fill=\"#15171c\"/>\n"
    );
    for (row, line) in text.lines().enumerate() {
        let y = 30.0 + row as f64 * LINE;
        let mut column = 0;
        for piece in line.split('\x1b') {
            let (code, words) = match piece.strip_prefix('[').and_then(|p| p.split_once('m')) {
                Some(split) => split,
                None => ("0", piece),
            };
            let class = match code {
                "2" => " class=\"d\"",
                "36" => " class=\"a\"",
                "33" => " class=\"w\"",
                "1" => " class=\"b\"",
                _ => "",
            };
            let cells = since::output::width(words);
            let lead = words.len() - words.trim_start().len();
            let shown = words.trim();
            if !shown.is_empty() {
                let shown = shown
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                let wide = since::output::width(words.trim());
                let _ = writeln!(
                    out,
                    "<text{class} x=\"{:.2}\" y=\"{y:.0}\" textLength=\"{:.2}\" xml:space=\"preserve\">{shown}</text>",
                    14.0 + (column + lead) as f64 * CELL,
                    wide as f64 * CELL,
                );
            }
            column += cells;
        }
    }
    out.push_str("</svg>\n");
    out
}

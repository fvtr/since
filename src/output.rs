//! Text for people, JSON for scripts, Markdown for issues.
//!
//! Everything that is printed goes through [`clean`] or [`Public`] first:
//! names and config lines come from files anyone could have written.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::merge::Changes;
use crate::model::{Act, Event, Kind, Sure};
use crate::redact;
use crate::sources::history::Ran;
use crate::trace::{Answer, Rel, Touch, Trace};
use crate::when;

/// How to print.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub color: bool,
    /// Columns, or `None` when it goes into a file or a pipe.
    pub width: Option<usize>,
    pub unicode: bool,
    /// Nothing folded.
    pub all: bool,
    /// Where every line comes from.
    pub why: bool,
}

/// Lines shown under "most likely to matter" before the rest is folded.
const TOP: usize = 9;

/// Removes what could move the cursor or hide text, and secrets.
pub fn clean(text: &str) -> String {
    let safe: String = text
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control() && !unseen(*c))
        .collect();
    redact::line(&safe)
}

/// Characters that show nothing: they turn the writing direction around or make
/// two different names look the same.
fn unseen(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Columns a terminal uses for this text.
pub fn width(text: &str) -> usize {
    text.chars()
        .map(|c| match c as u32 {
            0x0300..=0x036f | 0xfe00..=0xfe0f | 0x200d => 0,
            0x1100..=0x115f
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe6f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f300..=0x1faff
            | 0x20000..=0x3fffd => 2,
            _ => 1,
        })
        .sum()
}

fn cut(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 3;
    for c in text.chars() {
        let w = width(c.encode_utf8(&mut [0; 4]));
        if used + w > max {
            break;
        }
        used += w;
        out.push(c);
    }
    format!("{}...", out.trim_end())
}

/// The end of a path says more than its beginning.
fn cut_name(text: &str, max: usize) -> String {
    if width(text) <= max
        || !text.contains(['/', '\\'])
        || text.contains(' ') && !text.starts_with(['~', '/'])
    {
        return cut(text, max);
    }
    let mut tail = String::new();
    let mut used = 3;
    for c in text.chars().rev() {
        used += width(c.encode_utf8(&mut [0; 4]));
        if used > max {
            break;
        }
        tail.insert(0, c);
    }
    // From a whole folder name on, if that leaves enough.
    let whole = tail.find(['/', '\\']).filter(|at| tail.len() - at > 8);
    format!("...{}", &tail[whole.unwrap_or(0)..])
}

fn pad(text: &str, to: usize) -> String {
    format!("{text}{}", " ".repeat(to.saturating_sub(width(text))))
}

#[derive(Clone, Copy)]
enum Ink {
    Plain,
    Dim,
    Accent,
    Warn,
    Bold,
}

struct Printer<'a> {
    ctx: &'a Ctx,
    style: Style,
    out: String,
    /// A `~` was printed and needs explaining: the date of a file.
    rough: bool,
    /// The same: between two runs.
    between: bool,
}

impl Printer<'_> {
    fn ink(&self, ink: Ink, text: &str) -> String {
        let code = match ink {
            Ink::Plain => return text.to_string(),
            Ink::Dim => "2",
            Ink::Accent => "36",
            Ink::Warn => "33",
            Ink::Bold => "1",
        };
        if self.style.color && !text.trim().is_empty() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    fn line(&mut self, text: &str) {
        self.out.push_str(text.trim_end());
        self.out.push('\n');
    }

    fn room(&self) -> usize {
        self.style.width.unwrap_or(usize::MAX).max(40)
    }

    /// Names get at most this much of the screen.
    fn longest_name(&self) -> usize {
        (self.room().min(100) * 3 / 10).min(24)
    }

    fn dot(&self) -> &'static str {
        if self.style.unicode {
            " · "
        } else {
            ", "
        }
    }

    /// Wrapped text, indented by two.
    fn paragraph(&mut self, text: &str, ink: Ink) {
        let room = self.room().min(100) - 2;
        let mut line = String::new();
        let mut lines = Vec::new();
        for word in text.split(' ') {
            if !line.is_empty() && width(&line) + 1 + width(word) > room {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
        for line in lines {
            let line = self.ink(ink, &line);
            self.line(&format!("  {line}"));
        }
    }

    fn heading(&mut self, text: &str) {
        let text = self.ink(Ink::Dim, text);
        self.line("");
        self.line(&format!("  {text}"));
    }

    fn time(&mut self, event: &Event) -> String {
        let text = short_time(self.ctx, event.at, event.sure);
        if text.starts_with('~') {
            self.rough |= event.sure == Sure::File;
            self.between |= event.sure != Sure::File;
        }
        text
    }
}

/// `14:02`, `Wed 14:02`, `Dec 24`; with `~` when it is not from a record.
fn short_time(ctx: &Ctx, at: i64, sure: Sure) -> String {
    let (at, now) = (ctx.zoned(at), ctx.zoned(ctx.now));
    let days = when::days_between(&at, &now);
    let same_year = at.year() == now.year();
    let text = match (days, sure) {
        (0, Sure::Day) => "today".to_string(),
        (0, _) => at.strftime("%H:%M").to_string(),
        (1..=6, Sure::Day) => at.strftime("%a").to_string(),
        (1..=6, _) => at.strftime("%a %H:%M").to_string(),
        _ if same_year => at.strftime("%b %-d").to_string(),
        _ => at.strftime("%Y-%m-%d").to_string(),
    };
    match sure {
        Sure::Exact | Sure::Day => text,
        Sure::File | Sure::Between(_) => format!("~{text}"),
    }
}

/// `4.1 -> 4.2`, `4.2`, `4.2 (new)`, `4.1 removed`, `edited`.
fn change(event: &Event) -> String {
    let (from, to) = (event.from.as_deref(), event.to.as_deref());
    match (event.act, from, to) {
        (Act::Downgraded, Some(a), Some(b)) => format!("{a} -> {b} (older)"),
        (_, Some(a), Some(b)) => format!("{a} -> {b}"),
        (Act::Removed, v, _) => format!("{} removed", v.unwrap_or("")).trim().to_string(),
        (Act::Reinstalled, _, v) => format!("{} reinstalled", v.unwrap_or(""))
            .trim()
            .to_string(),
        (Act::Installed, _, Some(v)) => format!("{v} (new)"),
        (Act::Installed, _, None) => "new".into(),
        (Act::Edited, ..) => "changed".into(),
        (Act::Happened, ..) => String::new(),
        (_, _, v) => v.unwrap_or("").to_string(),
    }
}

fn counted(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

struct Row {
    time: String,
    name: String,
    change: String,
    details: Vec<String>,
    under: Vec<String>,
    /// Never cut: somebody may want to open that file.
    why: Option<String>,
    warn: bool,
}

impl Printer<'_> {
    fn row_of(&mut self, event: &Event, how: Option<&str>) -> Row {
        let mut details: Vec<String> = Vec::new();
        let mut change = change(event);
        let mut notes: Vec<String> = event.notes.iter().map(|n| clean(n)).collect();
        // "2 lines added" says more than "changed".
        if change == "changed" && !notes.is_empty() && !event.diff.is_empty() {
            change = notes.remove(0);
        }
        if change == "new" && notes.first().is_some_and(|n| n == "new file") {
            change = notes.remove(0);
        }
        if let Some(how) = how {
            details.push(clean(how));
        }
        if !matches!(
            event.src,
            "" | "config"
                | "path"
                | "startup"
                | "file"
                | "macos"
                | "etc"
                | "registry"
                | "command"
                | "extensions"
                | "agents"
                | "windows"
                | "apps"
        ) {
            details.push(event.src.to_string());
        }
        details.extend(notes);
        let mut under: Vec<String> = Vec::new();
        let mut why = None;
        let show = if self.style.all { usize::MAX } else { 4 };
        let is_list = event.src == "path";
        if !is_list && event.kind != Kind::Project || self.style.all {
            under.extend(event.diff.iter().take(show).map(|l| clean(l)));
            if event.diff.len() > under.len() {
                under.push(format!(
                    "{} more with --all",
                    counted(event.diff.len() - under.len(), "line")
                ));
            }
        }
        if self.style.why && !event.why.is_empty() {
            why = Some(format!("from {}", clean(&event.why)));
        }
        Row {
            time: self.time(event),
            name: clean(&event.name),
            change: clean(&change),
            details,
            under,
            why,
            warn: event.kind == Kind::Shadow,
        }
    }

    /// Rows with shared columns.
    fn table(&mut self, rows: &[Row], time_width: usize, name_width: usize) {
        let change_width = rows
            .iter()
            .map(|r| width(&r.change))
            .filter(|w| *w <= 26)
            .max()
            .unwrap_or(0);
        let room = self.room();
        for row in rows {
            let time = pad(&row.time, time_width);
            let limit = if self.style.width.is_some() {
                name_width.max(12)
            } else {
                usize::MAX
            };
            // A long name may use the room of an empty change.
            let name = if row.change.is_empty() {
                cut_name(&row.name, limit.saturating_add(change_width))
            } else {
                cut_name(&row.name, limit)
            };
            let start = 2 + time_width + 2;
            let mut used = start + width(&pad(&name, name_width)) + 2;
            let mut text = format!(
                "  {}  {}  ",
                self.ink(Ink::Dim, &time),
                self.ink(Ink::Bold, &name) + &" ".repeat(name_width.saturating_sub(width(&name)))
            );
            let change = cut(&row.change, room.saturating_sub(used).max(8));
            text.push_str(&self.versions(&change));
            // Details start in one column; a long name eats into the gap.
            let column = start + name_width + 2 + change_width + 2;
            let gap = column.saturating_sub(used + width(&change)).max(2);
            used += width(&change) + gap;
            let mut line = String::new();
            let mut below = None;
            for detail in &row.details {
                let extra = if line.is_empty() { 0 } else { 3 };
                let left = room.saturating_sub(used + width(&line) + extra);
                if width(detail) <= left {
                    if !line.is_empty() {
                        line.push_str(self.dot());
                    }
                    line.push_str(detail);
                } else if row.warn {
                    // The point of the whole line: never cut, it gets its own.
                    below = Some(detail);
                } else {
                    // Cut the one that doesn't fit, unless little would be left.
                    if left >= 14 {
                        if !line.is_empty() {
                            line.push_str(self.dot());
                        }
                        line.push_str(&cut(detail, left));
                    }
                    break;
                }
            }
            if !line.is_empty() {
                text.push_str(&" ".repeat(gap));
                text.push_str(&self.ink(if row.warn { Ink::Warn } else { Ink::Dim }, &line));
            }
            self.line(&text);
            if let Some(below) = below {
                let below = self.ink(Ink::Warn, below);
                self.line(&format!("{}{below}", " ".repeat(start + 2)));
            }
            for under in &row.under {
                let under = cut(under, room.saturating_sub(start + 2));
                let under = self.ink(Ink::Dim, &under);
                self.line(&format!("{}{under}", " ".repeat(start + 2)));
            }
            if let Some(why) = &row.why {
                let why = self.ink(Ink::Dim, why);
                self.line(&format!("{}{why}", " ".repeat(start + 2)));
            }
        }
    }

    /// The new version in the accent colour, everything else plain.
    fn versions(&self, change: &str) -> String {
        if let Some((from, to)) = change.split_once(" -> ") {
            return format!(
                "{} {}",
                self.ink(Ink::Dim, &format!("{from} ->")),
                self.ink(Ink::Accent, to)
            );
        }
        self.ink(Ink::Accent, change)
    }
}

/// The word for a group under "everything else".
fn group(event: &Event) -> String {
    match event.kind {
        Kind::Extension => event
            .notes
            .first()
            .cloned()
            .unwrap_or_else(|| "extensions".into()),
        Kind::Agent => "agents".into(),
        Kind::Network => "network".into(),
        Kind::Boot => "boot".into(),
        Kind::App if event.src != "flatpak" && event.src != "snap" => "apps".into(),
        Kind::Config => "config".into(),
        Kind::Command => "commands".into(),
        _ if event.src.is_empty() => event
            .notes
            .first()
            .map(|n| n.trim_start_matches("installed by ").to_string())
            .unwrap_or_else(|| "tools".into()),
        _ => event.src.into(),
    }
}

/// `sqlite 3.51.1 -> 3.51.2` for a list in one line.
fn brief(event: &Event) -> String {
    format!("{} {}", clean(&event.name), clean(&change(event)))
        .trim()
        .to_string()
}

pub fn text(ctx: &Ctx, style: Style, changes: &Changes, looked: &str) -> String {
    let mut p = Printer {
        ctx,
        style,
        out: String::new(),
        rough: false,
        between: false,
    };
    let since = when::words(&ctx.zoned(ctx.start), &ctx.zoned(ctx.now));
    p.line("");
    if changes.events.is_empty() {
        p.paragraph(&format!("Nothing changed since {since}."), Ink::Plain);
        p.paragraph(looked, Ink::Dim);
        footer(&mut p, changes, &[]);
        return p.out;
    }
    let title = format!("{} since {since}", counted(changes.events.len(), "change"));
    p.line(&format!("  {title}"));

    let mut top: Vec<&Event> = changes
        .events
        .iter()
        .filter(|e| e.kind.matters() && !e.dep)
        .collect();
    top.sort_by_key(|e| (e.kind, -e.at));
    let mut rest: Vec<&Event> = changes
        .events
        .iter()
        .filter(|e| !e.kind.matters() || e.dep)
        .collect();
    if !style.all && top.len() > TOP {
        rest.extend(top.split_off(TOP));
        rest.sort_by_key(|e| -e.at);
    }
    let widest = changes
        .events
        .iter()
        .map(|e| width(&short_time(ctx, e.at, e.sure)))
        .max()
        .unwrap_or(5);
    let rows: Vec<Row> = top.iter().map(|e| p.row_of(e, None)).collect();
    let mut groups: Vec<(String, Vec<&Event>)> = Vec::new();
    for event in &rest {
        let name = group(event);
        match groups.iter_mut().find(|(n, _)| *n == name) {
            Some((_, list)) => list.push(event),
            None => groups.push((name, vec![event])),
        }
    }
    let most_name = p.longest_name();
    let names = rows
        .iter()
        .map(|r| width(&r.name))
        .chain(groups.iter().map(|(n, _)| width(n)))
        .map(|w| w.min(most_name))
        .max()
        .unwrap_or(8);
    if !rows.is_empty() {
        p.heading("most likely to matter");
        p.table(&rows, widest, names);
    }
    if !groups.is_empty() {
        if !rows.is_empty() {
            p.heading("everything else");
        } else {
            p.line("");
        }
        for (name, list) in &groups {
            let shown_above = top.iter().any(|e| group(e) == *name);
            print_group(&mut p, name, list, shown_above, widest, names);
        }
    }
    let sources: Vec<&str> = changes.events.iter().map(|e| e.src).collect();
    footer(&mut p, changes, &sources);
    p.out
}

fn print_group(
    p: &mut Printer,
    name: &str,
    list: &[&Event],
    shown_above: bool,
    time_width: usize,
    name_width: usize,
) {
    let quiet = matches!(
        list[0].kind,
        Kind::Package | Kind::Extension | Kind::Data | Kind::Runtime | Kind::Agent | Kind::Startup
    ) || list[0].dep;
    let most = if p.style.all {
        usize::MAX
    } else if quiet {
        3
    } else {
        6
    };
    // Libraries fold as a whole; elsewhere hiding a single line saves nothing.
    let single = if list.len() <= most.saturating_add(usize::from(!quiet)) {
        list.len()
    } else if quiet {
        0
    } else {
        most
    };
    let room = p.room();
    let indent = 2 + time_width + 2 + name_width + 2;
    for (i, event) in list[..single].iter().enumerate() {
        let row = p.row_of(event, None);
        let time = pad(&row.time, time_width);
        let label = if i == 0 { name } else { "" };
        let mut details = row.details;
        // The group already says these.
        details.retain(|d| d != name && !d.ends_with(&format!(" {name}")));
        let body = room.saturating_sub(indent);
        // A version is worth more than the end of a very long name.
        let keep = (width(&row.change) + 1).min(body / 2);
        let item = cut_name(&row.name, body - keep);
        let mut used = width(&item);
        let mut line = item.clone();
        if !row.change.is_empty() {
            let change = cut(&row.change, body.saturating_sub(used + 1));
            used += 1 + width(&change);
            line = format!("{line} {}", p.versions(&change));
        }
        for detail in details {
            let left = body.saturating_sub(used + 3);
            if width(&detail) > left && left < 14 {
                break;
            }
            let detail = cut(&detail, left);
            used += 3 + width(&detail);
            line.push_str(&p.ink(Ink::Dim, &format!("{}{detail}", p.dot())));
        }
        let label = cut(label, name_width.max(12));
        let text = format!(
            "  {}  {}  {line}",
            p.ink(Ink::Dim, &time),
            pad(&label, name_width)
        );
        p.line(&text);
        for under in &row.under {
            let left = (indent + 2).min(p.room().min(100) / 3);
            let under = cut(under, room.saturating_sub(left));
            let under = p.ink(Ink::Dim, &under);
            p.line(&format!("{}{under}", " ".repeat(left)));
        }
        if let Some(why) = &row.why {
            let left = (indent + 2).min(p.room().min(100) / 3);
            let why = p.ink(Ink::Dim, why);
            p.line(&format!("{}{why}", " ".repeat(left)));
        }
    }
    let folded = &list[single..];
    if folded.is_empty() {
        return;
    }
    // The ones asked for by name say more than what came along.
    let mut order: Vec<&&Event> = folded.iter().collect();
    order.sort_by_key(|e| (e.dep, !e.kind.matters(), e.from.is_none()));
    let more = if shown_above || single > 0 {
        " more"
    } else {
        ""
    };
    let mut text = if more.is_empty() {
        format!("{} changes: ", folded.len())
    } else {
        format!("{}{more}: ", folded.len())
    };
    let body = room.saturating_sub(indent).clamp(8, 200);
    let limit = (body * 2).saturating_sub(12);
    let mut named = 0;
    for event in &order {
        let next = brief(event);
        if width(&text) + width(&next) + 2 > limit {
            break;
        }
        if named > 0 {
            text.push_str(", ");
        }
        text.push_str(&next);
        named += 1;
    }
    if named < folded.len() {
        text.push_str(if named == 0 { "see --all" } else { ", ..." });
    }
    let time = p.time(folded[0]);
    let label = if single == 0 { name } else { "" };
    let mut first = true;
    for line in wrap(&text, body) {
        let (time, label) = if first {
            (time.as_str(), label)
        } else {
            ("", "")
        };
        first = false;
        let text = format!(
            "  {}  {}  {line}",
            p.ink(Ink::Dim, &pad(time, time_width)),
            pad(&cut(label, name_width.max(12)), name_width)
        );
        p.line(&text);
    }
}

fn wrap(text: &str, room: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().expect("never empty");
        if !line.is_empty() && width(line) + 1 + width(word) > room {
            lines.push(word.to_string());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines
}

/// Which installer commands did it, then what the reader should know.
fn footer(p: &mut Printer, changes: &Changes, sources: &[&str]) {
    let ran: Vec<&Ran> = changes
        .ran
        .iter()
        .filter(|r| {
            sources.iter().any(|s| {
                *s == r.src || (r.src == "tools" && s.is_empty()) || (r.src == "rpm" && *s == "dnf")
            })
        })
        .collect();
    if !ran.is_empty() {
        p.heading("commands that ran");
        let most = if p.style.all { usize::MAX } else { 5 };
        let skip = ran.len().saturating_sub(most);
        if skip > 0 {
            let text = p.ink(Ink::Dim, &format!("{skip} earlier ones, see --all"));
            p.line(&format!("  {text}"));
        }
        for r in &ran[skip..] {
            let time = short_time(p.ctx, r.at, Sure::Exact);
            let line = cut(&clean(&r.line), p.room().saturating_sub(16));
            let text = format!("  {}  {line}", p.ink(Ink::Dim, &time));
            p.line(&text);
        }
    }
    let mut notes: Vec<String> = Vec::new();
    let what = match (p.rough, p.between) {
        (true, true) => "the date of a file, or some time between two runs of since",
        (true, false) => "the date of a file, not of a record",
        (false, true) => "some time between two runs of since",
        _ => "",
    };
    if !what.is_empty() {
        notes.push(format!("~ roughly: {what}"));
    }
    notes.extend(changes.notes.iter().map(|n| clean(n)));
    if !notes.is_empty() {
        p.line("");
        for note in notes {
            p.paragraph(&note, Ink::Dim);
        }
    }
    p.line("");
}

/// The answer to `since yesterday ffmpeg`.
pub fn command_text(
    ctx: &Ctx,
    style: Style,
    trace: &Trace,
    answer: &Answer,
    changes: &Changes,
) -> String {
    let mut p = Printer {
        ctx,
        style,
        out: String::new(),
        rough: false,
        between: false,
    };
    p.line("");
    let shown = clean(&ctx.short(&trace.hits[0]));
    let real = clean(&ctx.short(&trace.real));
    let name = p.ink(Ink::Bold, &clean(&trace.name));
    let mut place = if shown == real {
        shown
    } else {
        format!("{shown} -> {real}")
    };
    place = cut(&place, p.room().saturating_sub(4 + width(&trace.name)));
    let place = p.ink(Ink::Dim, &place);
    p.line(&format!("  {name}  {place}"));
    p.line("");
    for sentence in sentences(ctx, trace, answer) {
        p.paragraph(&clean(&sentence), Ink::Plain);
    }
    if trace.hits.len() > 1 && !trace.real.starts_with("/usr/bin") {
        let others: Vec<String> = trace.hits[1..].iter().map(|h| ctx.short(h)).collect();
        p.paragraph(
            &clean(&format!(
                "Also in PATH, but not used: {}.",
                others.join(", ")
            )),
            Ink::Dim,
        );
    }
    let (near, wide): (Vec<&Touch>, Vec<&Touch>) = answer
        .touches
        .iter()
        .partition(|t| t.rel != Rel::Everything);
    let times = answer
        .touches
        .iter()
        .map(|t| width(&short_time(ctx, t.event.at, t.event.sure)))
        .max()
        .unwrap_or(5);
    let most_name = p.longest_name();
    let names = answer
        .touches
        .iter()
        .map(|t| width(&clean(&t.event.name)))
        .map(|w| w.min(most_name))
        .max()
        .unwrap_or(8);
    let most = if style.all { usize::MAX } else { 12 };
    for (title, list) in [
        ("could have affected it, most direct first", near),
        ("could have affected every command", wide),
    ] {
        if list.is_empty() {
            continue;
        }
        p.heading(title);
        let (list, bundles) = if style.all {
            (list, Vec::new())
        } else {
            unbundle(list)
        };
        let mut rows: Vec<Row> = list
            .iter()
            .take(most)
            .map(|t| {
                p.row_of(
                    &t.event,
                    (t.rel != Rel::Everything).then_some(t.how.as_str()),
                )
            })
            .collect();
        let hidden = list.len() - rows.len();
        for (what, all) in &bundles {
            let some: Vec<String> = all.iter().take(3).map(|t| clean(&t.event.name)).collect();
            rows.push(Row {
                time: p.time(&all[0].event),
                name: format!("{} {what}s", all.len()),
                change: String::new(),
                details: vec![format!("{}, ...", some.join(", "))],
                under: Vec::new(),
                why: None,
                warn: false,
            });
        }
        p.table(&rows, times, names);
        if hidden > 0 {
            let text = p.ink(Ink::Dim, &format!("{hidden} more with --all"));
            p.line(&format!("  {text}"));
        }
    }
    p.line("");
    p.paragraph(&format!("checked: {}", answer.checked), Ink::Dim);
    let sources: Vec<&str> = answer.touches.iter().map(|t| t.event.src).collect();
    footer(&mut p, changes, &sources);
    p.out
}

/// "claude skill", for things that come by the dozen.
fn bundle(touch: &Touch) -> Option<&str> {
    let event = &touch.event;
    (event.kind == Kind::Agent && event.act != Act::Edited)
        .then(|| event.notes.first().map(String::as_str))
        .flatten()
}

/// Takes groups of more than three out of the list.
fn unbundle(list: Vec<&Touch>) -> (Vec<&Touch>, Vec<(String, Vec<&Touch>)>) {
    let mut groups: BTreeMap<String, Vec<&Touch>> = BTreeMap::new();
    for touch in &list {
        if let Some(what) = bundle(touch) {
            groups.entry(what.to_string()).or_default().push(touch);
        }
    }
    groups.retain(|_, all| all.len() > 3);
    let left = list
        .into_iter()
        .filter(|t| !bundle(t).is_some_and(|b| groups.contains_key(b)))
        .collect();
    (left, groups.into_iter().collect())
}

/// A name for between backticks. One with backticks of its own could end the
/// quote early, and GitHub would read the rest.
fn tame(name: &str) -> String {
    name.replace('`', "'")
}

/// One or two sentences a tired person understands. Says what happened, never
/// that it is the cause.
pub fn sentences(ctx: &Ctx, trace: &Trace, answer: &Answer) -> Vec<String> {
    let now = ctx.zoned(ctx.now);
    let name = &tame(&trace.name);
    let mut out = Vec::new();
    for (lib, by) in trace.missing.iter().take(2) {
        let (lib, whose) = (tame(lib), tame(by));
        let short = lib.rsplit(['/', '\\']).next().unwrap_or(&lib);
        let who = if *by == trace.name || *by == crate::trace::label(&trace.real) {
            format!("`{name}` loads `{short}`")
        } else {
            format!("`{whose}`, which `{name}` loads, needs `{short}`")
        };
        out.push(format!("{who}, and that file isn't there ({lib})."));
    }
    let tell = |t: &Touch| -> String {
        let e = &t.event;
        let clock = !matches!(e.sure, Sure::Day);
        let mut at = when::in_sentence(&ctx.zoned(e.at), &now, clock);
        if let Sure::Between(after) = e.sure {
            let after = when::in_sentence(&ctx.zoned(after), &now, true);
            at = format!("some time after {}", after.trim_start_matches("on "));
        }
        let (from, to) = (e.from.as_deref().map(tame), e.to.as_deref().map(tame));
        match (e.act, &from, &to) {
            (_, Some(a), Some(b)) if e.kind == Kind::Shadow && e.src == "path" => {
                format!("now comes from {b}, it was {a}")
            }
            (_, Some(a), Some(b)) => format!("went {a} -> {b} {at}"),
            (Act::Removed, ..) => format!("was removed {at}"),
            (Act::Reinstalled, ..) => format!("was reinstalled {at}"),
            (Act::Installed, _, Some(v)) => format!("was installed ({v}) {at}"),
            (Act::Installed, ..) => format!("was installed {at}"),
            (Act::Edited, ..) => format!("changed {at}"),
            (_, _, Some(v)) => format!("was installed or updated (now {v}) {at}"),
            _ => format!("was installed or updated {at}"),
        }
    };
    let near: Vec<&Touch> = answer
        .touches
        .iter()
        .filter(|t| t.rel != Rel::Everything)
        .collect();
    let itself = near.iter().find(|t| t.rel == Rel::Itself);
    let others: Vec<&&Touch> = near.iter().filter(|t| t.rel != Rel::Itself).collect();
    // Forty skills are one kind of thing, not forty.
    let count = |list: &[&&Touch]| -> usize {
        let loose = list.iter().filter(|t| bundle(t).is_none()).count();
        let kinds: std::collections::BTreeSet<_> = list.iter().filter_map(|t| bundle(t)).collect();
        loose + kinds.len()
    };
    let since = when::words(&ctx.zoned(ctx.start), &now);
    match (itself, others.first()) {
        (Some(own), _) => {
            let front = own
                .event
                .notes
                .iter()
                .find(|n| n.contains("in front of "))
                .map(|n| format!(", {}", tame(n.trim_start_matches("its "))))
                .unwrap_or_default();
            let what = if own.event.name == trace.name || own.event.src == "file" {
                format!("`{name}` itself ")
            } else {
                format!("`{name}` comes from `{}`, which ", tame(&own.event.name))
            };
            out.push(format!("{what}{}{front}.", tell(own)));
            if !others.is_empty() {
                out.push(format!(
                    "{} it uses changed too.",
                    count_things(count(&others))
                ));
            }
        }
        (None, Some(first)) => {
            let article = match first.rel {
                Rel::Interpreter => "which runs it",
                _ => first.how.as_str(),
            };
            out.push(format!(
                "`{name}` itself didn't change. `{}`, {article}, {}.",
                tame(&first.event.name),
                tell(first)
            ));
            if others.len() > 1 {
                out.push(format!("So did {}.", count_more(count(&others[1..]))));
            }
        }
        (None, None) => {
            out.push(format!("Nothing `{name}` uses changed since {since}."));
            if let Some(wide) = answer.touches.first() {
                out.push(format!(
                    "`{}` could affect every command, though: it {}.",
                    tame(&wide.event.name),
                    tell(wide)
                ));
            }
        }
    }
    out
}

fn count_things(n: usize) -> String {
    if n == 1 {
        "One thing".into()
    } else {
        format!("{n} things")
    }
}

fn count_more(n: usize) -> String {
    if n == 1 {
        "1 other thing it uses".into()
    } else {
        format!("{n} other things it uses")
    }
}

/// Everything known about one change.
fn event_json(ctx: &Ctx, event: &Event) -> Value {
    let time = ctx.zoned(event.at);
    let mut value = json!({
        "time": time.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        "unix": event.at,
        "precision": match event.sure {
            Sure::Exact => "record",
            Sure::Day => "day",
            Sure::File => "file date",
            Sure::Between(_) => "between runs",
        },
        "kind": event.kind.word(),
        "likely_to_matter": event.kind.matters() && !event.dep,
        "source": if event.src.is_empty() { "tools" } else { event.src },
        "action": event.act.word(),
        "name": clean(&event.name),
        "from": event.from.as_deref().map(clean),
        "to": event.to.as_deref().map(clean),
        "dependency": event.dep,
        "notes": event.notes.iter().map(|n| clean(n)).collect::<Vec<_>>(),
        "lines": event.diff.iter().map(|n| clean(n)).collect::<Vec<_>>(),
        "evidence": clean(&event.why),
    });
    if let Sure::Between(after) = event.sure {
        value["after_unix"] = json!(after);
    }
    value
}

pub fn json(ctx: &Ctx, changes: &Changes, command: Option<(&Trace, &Answer)>) -> String {
    let start = ctx.zoned(ctx.start);
    let mut value = json!({
        "since": {
            "time": start.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
            "unix": ctx.start,
            "words": when::words(&start, &ctx.zoned(ctx.now)),
        },
        "compared_with_earlier_run": changes.compared,
        "notes": changes.notes.iter().map(|n| clean(n)).collect::<Vec<_>>(),
        "commands": changes.ran.iter().map(|r| json!({"unix": r.at, "line": clean(&r.line)})).collect::<Vec<_>>(),
    });
    if let Some((trace, answer)) = command {
        value["command"] = json!({
            "name": clean(&trace.name),
            "path": clean(&trace.hits[0].display().to_string()),
            "real_path": clean(&trace.real.display().to_string()),
            "also_in_path": trace.hits[1..].iter().map(|h| clean(&h.display().to_string())).collect::<Vec<_>>(),
            "answer": sentences(ctx, trace, answer).iter().map(|s| clean(s)).collect::<Vec<_>>().join(" "),
            "missing_libraries": trace.missing.iter().map(|(l, b)| json!({"library": clean(l), "needed_by": clean(b)})).collect::<Vec<_>>(),
            "checked": answer.checked,
        });
        value["changes"] = answer
            .touches
            .iter()
            .map(|t| {
                let mut e = event_json(ctx, &t.event);
                e["relation"] = json!(clean(&t.how));
                e
            })
            .collect();
    } else {
        value["changes"] = changes.events.iter().map(|e| event_json(ctx, e)).collect();
    }
    let mut text = serde_json::to_string_pretty(&value).unwrap_or_default();
    text.push('\n');
    text
}

/// Takes the home folder and the user's name out of text that will be public.
pub struct Public {
    swaps: Vec<(String, &'static str)>,
    user: Option<String>,
}

impl Public {
    pub fn new(ctx: &Ctx) -> Public {
        let home = ctx.home.display().to_string();
        let mut swaps = Vec::new();
        if ctx.home.components().count() > 1 {
            swaps.push((home.clone(), "~"));
            swaps.push((home.replace('\\', "/"), "~"));
        }
        let user = ctx
            .home
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            // Names that are also ordinary words would eat the report.
            .filter(|u| {
                u.len() >= 3
                    && !matches!(
                        u.as_str(),
                        "root"
                            | "user"
                            | "home"
                            | "admin"
                            | "node"
                            | "ubuntu"
                            | "docker"
                            | "runner"
                            | "dev"
                    )
            });
        Public { swaps, user }
    }

    pub fn text(&self, text: &str) -> String {
        let mut out = clean(text);
        for (long, short) in &self.swaps {
            out = out.replace(long, short);
        }
        for base in ["/Users/", "/home/", "C:\\Users\\", "C:/Users/"] {
            out = hide_after(&out, base);
        }
        if let Some(user) = &self.user {
            out = replace_word(&out, user, "<user>");
        }
        hide_addresses(&out)
    }
}

/// `jane@example.com` -> `<email>`. Not `git@github.com`, not `tool@1.2.3`.
fn hide_addresses(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let part = |c: char| c.is_ascii_alphanumeric() || "._%+-".contains(c);
        let start = rest[..at].rfind(|c| !part(c)).map_or(0, |i| {
            i + rest[i..].chars().next().map_or(1, char::len_utf8)
        });
        let tail = &rest[at + 1..];
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || ".-".contains(c)))
            .unwrap_or(tail.len());
        let host = tail[..end].trim_end_matches('.');
        let is_one = start < at
            && &rest[start..at] != "git"
            && host.starts_with(|c: char| c.is_ascii_alphabetic())
            && host.rsplit_once('.').is_some_and(|(_, last)| {
                last.len() > 1 && last.bytes().all(|b| b.is_ascii_alphabetic())
            });
        if is_one {
            out.push_str(&rest[..start]);
            out.push_str("<email>");
            rest = &tail[host.len()..];
        } else {
            out.push_str(&rest[..=at]);
            rest = tail;
        }
    }
    out + rest
}

/// `name = Jane Doe` in a git config.
fn hide_name(line: &str) -> String {
    match line.split_once('=') {
        Some((key, _)) if key.trim_start_matches(['+', '-', ' ']).trim() == "name" => {
            format!("{key}= <name>")
        }
        _ => line.to_string(),
    }
}

/// Text in backticks. GitHub turns `@name` into a notification, `#1` into a
/// link and `<b>` into HTML anywhere else.
fn quoted(text: &str) -> String {
    let text = text.replace('`', "'");
    if text.trim().is_empty() {
        return String::new();
    }
    format!("`{}`", text.trim())
}

/// Would GitHub make something of this?
fn speaks(text: &str) -> bool {
    text.contains(['@', '<', '[', ']', '*', '_', '#', '&', '\\', '~', '!'])
        || text.contains("://")
        || text.contains("www.")
}

/// The same, only where a word needs it. What is in backticks already stays.
fn guarded(text: &str) -> String {
    let text = if text.matches('`').count() % 2 == 1 {
        text.replace('`', "'")
    } else {
        text.to_string()
    };
    let mut out = Vec::new();
    for (i, part) in text.split('`').enumerate() {
        if i % 2 == 1 {
            out.push(part.to_string());
            continue;
        }
        let words: Vec<String> = part
            .split(' ')
            .map(|word| {
                if speaks(word) {
                    quoted(word)
                } else {
                    word.to_string()
                }
            })
            .collect();
        out.push(words.join(" "));
    }
    out.join("`")
}

/// `/Users/someone/x` -> `/Users/<user>/x`, whoever it is.
fn hide_after(text: &str, base: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(base) {
        let (head, tail) = rest.split_at(at + base.len());
        out.push_str(head);
        let end = tail
            .find(|c: char| "/\\;,:\"'`|)".contains(c) || c.is_whitespace())
            .unwrap_or(tail.len());
        let name = &tail[..end];
        out.push_str(if matches!(name, "" | "Shared" | "Public" | "linuxbrew") {
            name
        } else {
            "<user>"
        });
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn replace_word(text: &str, word: &str, with: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let part = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    while let Some(at) = rest.to_ascii_lowercase().find(&word.to_ascii_lowercase()) {
        let before = out
            .chars()
            .last()
            .filter(|_| at == 0)
            .or(rest[..at].chars().last());
        let after = rest[at + word.len()..].chars().next();
        out.push_str(&rest[..at]);
        out.push_str(if part(before) || part(after) {
            &rest[at..at + word.len()]
        } else {
            with
        });
        rest = &rest[at + word.len()..];
    }
    out.push_str(rest);
    out
}

pub fn markdown(
    ctx: &Ctx,
    changes: &Changes,
    command: Option<(&Trace, &Answer)>,
    system: &str,
    all: bool,
) -> String {
    let public = Public::new(ctx);
    let cell = |t: &str| {
        let text = public.text(t);
        let text = if text.contains('`') || speaks(&text) {
            quoted(&text)
        } else {
            text
        };
        text.replace('|', "\\|")
    };
    let name_cell = |t: &str| quoted(&public.text(t)).replace('|', "\\|");
    let since = when::words(&ctx.zoned(ctx.start), &ctx.zoned(ctx.now));
    let mut out = String::new();
    let count = command.map_or(changes.events.len(), |(_, a)| a.touches.len());
    let about = command.map_or(String::new(), |(t, _)| {
        format!(
            " that could have affected {}",
            quoted(&public.text(&t.name))
        )
    });
    let system = if system.is_empty() {
        String::new()
    } else {
        format!(" ({})", public.text(system))
    };
    let _ = writeln!(
        out,
        "**{}{about} since {since}**{system}\n",
        counted(count, "change")
    );
    if let Some((trace, answer)) = command {
        for line in sentences(ctx, trace, answer) {
            let _ = writeln!(out, "{}", guarded(&public.text(&line)));
        }
        let _ = writeln!(out);
    }
    let mut rows: Vec<(&Event, Option<&str>)> = match command {
        Some((_, answer)) => answer
            .touches
            .iter()
            .map(|t| (&t.event, Some(t.how.as_str())))
            .collect(),
        None => changes.events.iter().map(|e| (e, None)).collect(),
    };
    if command.is_none() {
        rows.sort_by_key(|(e, _)| {
            (
                !e.kind.matters() || e.dep,
                if e.kind.matters() { e.kind } else { Kind::Boot },
                -e.at,
            )
        });
    }
    if rows.is_empty() {
        return out;
    }
    let _ = writeln!(out, "| when | what | change | details |\n|---|---|---|---|");
    let most = if all { usize::MAX } else { 60 };
    let mut diffs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (event, how) in rows.iter().take(most) {
        let mut details: Vec<String> = how.iter().map(|h| cell(h)).collect();
        if !event.src.is_empty() {
            details.push(event.src.into());
        }
        details.extend(event.notes.iter().map(|n| cell(n)));
        let time = ctx.zoned(event.at);
        let time = if event.sure == Sure::Day {
            time.strftime("%Y-%m-%d").to_string()
        } else {
            time.strftime("%Y-%m-%d %H:%M").to_string()
        };
        let rough = if matches!(event.sure, Sure::File | Sure::Between(_)) {
            "~"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "| {rough}{time} | {} | {} | {} |",
            name_cell(&event.name),
            cell(&change(event)),
            details.join(", ")
        );
        // Lines of config files name servers and people. Only when asked for.
        if !event.diff.is_empty() && event.src != "path" && (all || event.kind == Kind::Project) {
            let git = event.name.contains("gitconfig") || event.name.contains("git/config");
            let line = |l: &String| public.text(&if git { hide_name(l) } else { l.clone() });
            diffs.insert(
                quoted(&public.text(&event.name)),
                event.diff.iter().map(line).collect(),
            );
        }
    }
    if rows.len() > most {
        let _ = writeln!(out, "\n{} more with `--all`", rows.len() - most);
    }
    for (name, lines) in diffs {
        let _ = writeln!(out, "\n{name}\n```diff");
        for line in lines.iter().take(if all { usize::MAX } else { 40 }) {
            // A line of backticks must not end the block.
            let _ = writeln!(out, "{}", line.replace("```", "'''"));
        }
        let _ = writeln!(out, "```");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_and_cuts() {
        assert_eq!(width("abc"), 3);
        assert_eq!(width("日本"), 4);
        assert_eq!(cut("abcdefghij", 8), "abcde...");
        assert_eq!(cut("日本語日本語", 8), "日本...");
        assert_eq!(cut("short", 8), "short");
    }

    #[test]
    fn escape_codes_never_reach_the_terminal() {
        assert_eq!(clean("a\x1b[31mb\r\nc\u{202e}d"), "a[31mbcd");
    }

    #[test]
    fn names_of_people_leave_public_text() {
        let public = Public {
            swaps: vec![("/Users/jane".into(), "~")],
            user: Some("jane".into()),
        };
        assert_eq!(public.text("/Users/jane/.zshrc"), "~/.zshrc");
        assert_eq!(
            public.text("runs /home/bob/x and C:\\Users\\Al\\y"),
            "runs /home/<user>/x and C:\\Users\\<user>\\y"
        );
        assert_eq!(
            public.text("com.Jane.agent janet"),
            "com.<user>.agent janet"
        );
        assert_eq!(
            public.text("+ email = j.d@mail.example, git@github.com:x/y tool@1.2.3 @scope/x"),
            "+ email = <email>, git@github.com:x/y tool@1.2.3 @scope/x"
        );
    }

    #[test]
    fn markdown_that_does_nothing() {
        assert_eq!(guarded("a @b `@c` <d>"), "a `@b` `@c` `<d>`");
        assert_eq!(guarded("a ` @b"), "a ' `@b`");
        assert_eq!(quoted("a`b"), "`a'b`");
    }
}

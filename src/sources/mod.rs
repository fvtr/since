//! One function per place that keeps a record. Each gets the machine and
//! returns what it found; none may write, ask the network or need root.

use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ctx::{Ctx, Os};
use crate::model::Found;

pub mod apps;
pub mod brew;
pub mod configs;
pub mod editors;
pub mod history;
pub mod lang;
pub mod linux;
pub mod mac;
pub mod path;
pub mod project;
pub mod tools;
pub mod windows;

type Source = fn(&Ctx) -> Found;

const EVERYWHERE: &[(&str, Source)] = &[
    ("homebrew", brew::homebrew),
    ("npm", lang::npm),
    ("pip", lang::pip),
    ("tools", tools::tools),
    ("cargo", tools::cargo),
    ("go", tools::go),
    ("gem", lang::gem),
    ("editors", editors::extensions),
    ("jetbrains", editors::jetbrains),
    ("config", configs::configs),
    ("path", path::path),
    ("project", project::project),
    ("boot", path::boot),
];

const MAC: &[(&str, Source)] = &[
    ("macos", mac::install_history),
    ("apps", apps::applications),
    ("startup", mac::startup),
    ("macports", mac::macports),
];

const LINUX: &[(&str, Source)] = &[
    ("dpkg", linux::dpkg),
    ("pacman", linux::pacman),
    ("rpm", linux::rpm),
    ("apk", linux::apk),
    ("flatpak", linux::flatpak),
    ("snap", linux::snap),
    ("startup", linux::startup),
    ("etc", linux::etc),
    ("kernel", linux::kernel),
];

const WINDOWS: &[(&str, Source)] = &[
    ("windows", windows::system),
    ("programs", windows::programs),
    ("startup", windows::startup),
    ("updates", windows::updates),
    ("drivers", windows::drivers),
    ("scoop", windows::scoop),
    ("chocolatey", windows::chocolatey),
];

/// Nobody waits longer than this for a source.
const PATIENCE: Duration = Duration::from_secs(4);

pub struct Report {
    pub name: &'static str,
    pub found: Found,
    pub took: Duration,
}

/// Runs every source at the same time. A source that is slow or panics turns
/// into a note.
pub fn run_all(ctx: &Arc<Ctx>) -> (Vec<Report>, Vec<String>) {
    let ours = match ctx.os {
        Os::Mac => MAC,
        Os::Linux => LINUX,
        Os::Windows => WINDOWS,
    };
    let list: Vec<(&'static str, Source)> = EVERYWHERE.iter().chain(ours).copied().collect();
    let (send, receive) = mpsc::channel();
    for (i, (_, source)) in list.iter().enumerate() {
        let (send, ctx, source) = (send.clone(), Arc::clone(ctx), *source);
        std::thread::spawn(move || {
            let began = Instant::now();
            let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source(&ctx)));
            let _ = send.send((i, found.ok(), began.elapsed()));
        });
    }
    drop(send);
    let deadline = Instant::now() + PATIENCE;
    let mut slots: Vec<Option<(Option<Found>, Duration)>> = list.iter().map(|_| None).collect();
    while let Ok((i, found, took)) =
        receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        slots[i] = Some((found, took));
    }
    let mut reports = Vec::new();
    let mut notes = Vec::new();
    for ((name, _), slot) in list.iter().zip(slots) {
        match slot {
            Some((Some(found), took)) => reports.push(Report { name, found, took }),
            Some((None, _)) => notes.push(format!("{name}: could not be read (a bug in since)")),
            None => notes.push(format!(
                "{name}: no answer in {} seconds, skipped",
                PATIENCE.as_secs()
            )),
        }
    }
    (reports, notes)
}

//! Reads which libraries a program loads, straight from its headers.
//!
//! Only the header part of a file is read, so a 150 MB library costs a few
//! kilobytes. Every offset comes from the file and is treated as a lie until
//! it has been checked.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    MachO,
    Elf,
    Pe,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Links {
    pub format: Format,
    pub libs: Vec<Lib>,
    /// Folders to search, as written in the file.
    pub rpaths: Vec<String>,
    /// ELF only: `RUNPATH` applies to this file alone, `RPATH` also to what
    /// it loads.
    pub runpath: bool,
    /// ELF only: the loader.
    pub interpreter: Option<String>,
    /// CPU and word size, to skip libraries of the wrong kind.
    pub machine: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lib {
    pub name: String,
    /// The program runs without it.
    pub optional: bool,
}

/// Where the bytes come from. A trait so the tests can use a slice.
pub trait Bytes {
    fn size(&self) -> u64;
    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>>;

    fn at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let end = offset.checked_add(len as u64)?;
        if len > 4 << 20 || end > self.size() {
            return None;
        }
        self.read_at(offset, len)
    }

    /// Up to `len` bytes; fewer at the end of the file.
    fn upto(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let left = self.size().checked_sub(offset)?;
        let len = usize::try_from(left).unwrap_or(usize::MAX).min(len);
        self.at(offset, len)
    }

    fn string(&mut self, offset: u64) -> Option<String> {
        let bytes = self.upto(offset, 1024)?;
        let end = bytes.iter().position(|b| *b == 0)?;
        let text = std::str::from_utf8(&bytes[..end]).ok()?;
        (!text.is_empty()).then(|| text.to_string())
    }
}

impl Bytes for File {
    fn size(&self) -> u64 {
        self.metadata().map(|m| m.len()).unwrap_or(0)
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        self.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = vec![0; len];
        self.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }
}

impl Bytes for &[u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        let start = usize::try_from(offset).ok()?;
        self.get(start..start.checked_add(len)?).map(<[u8]>::to_vec)
    }
}

pub fn read(file: &mut impl Bytes) -> Option<Links> {
    let magic = file.at(0, 4)?;
    match magic[..] {
        [0x7f, b'E', b'L', b'F'] => elf(file),
        [b'M', b'Z', ..] => pe(file),
        [0xcf | 0xce, 0xfa, 0xed, 0xfe] => macho(file, 0),
        [0xca, 0xfe, 0xba, 0xbe | 0xbf] => fat(file, magic[3] == 0xbf),
        _ => None,
    }
}

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn u32be(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64be(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

const ARM64: u32 = 0x0100_000c;
const X86_64: u32 = 0x0100_0007;

/// A universal file: several Mach-O files in one. Java classes start with the
/// same four bytes, but claim at least 45 parts.
fn fat(file: &mut impl Bytes, wide: bool) -> Option<Links> {
    let head = file.at(0, 8)?;
    let count = u32be(&head, 4).filter(|n| (1..=20).contains(n))? as usize;
    let size = if wide { 32 } else { 20 };
    let table = file.at(8, count * size)?;
    let mut parts = Vec::new();
    for i in 0..count {
        let entry = &table[i * size..];
        let offset = if wide {
            u64be(entry, 8)?
        } else {
            u64::from(u32be(entry, 8)?)
        };
        parts.push((u32be(entry, 0)?, offset));
    }
    let ours = if cfg!(target_arch = "x86_64") {
        X86_64
    } else {
        ARM64
    };
    let (_, offset) = parts
        .iter()
        .find(|(cpu, _)| *cpu == ours)
        .or_else(|| parts.first())?;
    if *offset == 0 {
        return None;
    }
    macho(file, *offset)
}

fn macho(file: &mut impl Bytes, base: u64) -> Option<Links> {
    let head = file.at(base, 32)?;
    let wide = match u32le(&head, 0)? {
        0xfeed_facf => true,
        0xfeed_face => false,
        _ => return None,
    };
    let machine = u32le(&head, 4)?;
    let count = u32le(&head, 16)?.min(10_000);
    let size = u32le(&head, 20)? as usize;
    let commands = file.at(base + if wide { 32 } else { 28 }, size)?;
    let mut links = Links {
        format: Format::MachO,
        libs: Vec::new(),
        rpaths: Vec::new(),
        runpath: false,
        interpreter: None,
        machine,
    };
    let mut at = 0usize;
    for _ in 0..count {
        let (Some(kind), Some(len)) = (u32le(&commands, at), u32le(&commands, at + 4)) else {
            break;
        };
        let len = len as usize;
        let Some(command) = at
            .checked_add(len)
            .and_then(|end| commands.get(at..end))
            .filter(|c| c.len() >= 12)
        else {
            break;
        };
        let text = || {
            let start = u32le(command, 8)? as usize;
            let bytes = command.get(start..)?;
            let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
            Some(std::str::from_utf8(&bytes[..end]).ok()?.to_string())
        };
        match kind {
            // LOAD, REEXPORT, LOAD_UPWARD
            0xc | 0x8000_001f | 0x8000_0023 => {
                if let Some(name) = text() {
                    links.libs.push(Lib {
                        name,
                        optional: false,
                    });
                }
            }
            // LOAD_WEAK, LAZY_LOAD
            0x8000_0018 | 0x20 => {
                if let Some(name) = text() {
                    links.libs.push(Lib {
                        name,
                        optional: true,
                    });
                }
            }
            0x8000_001c => links.rpaths.extend(text()),
            _ => {}
        }
        at += len;
    }
    Some(links)
}

fn elf(file: &mut impl Bytes) -> Option<Links> {
    let head = file.upto(0, 64)?;
    let wide = match head.get(4)? {
        1 => false,
        2 => true,
        _ => return None,
    };
    let big = *head.get(5)? == 2;
    let half = |b: &[u8], at: usize| -> Option<u16> {
        let raw: [u8; 2] = b.get(at..at + 2)?.try_into().ok()?;
        Some(if big {
            u16::from_be_bytes(raw)
        } else {
            u16::from_le_bytes(raw)
        })
    };
    // An address or size: 8 bytes in a 64-bit file, 4 in a 32-bit one.
    let word = |b: &[u8], at: usize| -> Option<u64> {
        if wide {
            let raw: [u8; 8] = b.get(at..at + 8)?.try_into().ok()?;
            Some(if big {
                u64::from_be_bytes(raw)
            } else {
                u64::from_le_bytes(raw)
            })
        } else {
            let raw: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
            Some(u64::from(if big {
                u32::from_be_bytes(raw)
            } else {
                u32::from_le_bytes(raw)
            }))
        }
    };
    let kind_of = |b: &[u8]| -> Option<u32> {
        let raw: [u8; 4] = b.get(..4)?.try_into().ok()?;
        Some(if big {
            u32::from_be_bytes(raw)
        } else {
            u32::from_le_bytes(raw)
        })
    };
    let machine = u32::from(half(&head, 18)?) | if wide { 1 << 16 } else { 0 };
    let table = word(&head, if wide { 32 } else { 28 })?;
    let entry = usize::from(half(&head, if wide { 54 } else { 42 })?);
    let count = usize::from(half(&head, if wide { 56 } else { 44 })?);
    let smallest = if wide { 56 } else { 32 };
    if entry < smallest || entry > 256 || count > 4096 {
        return None;
    }
    let headers = file.at(table, entry * count)?;
    let mut loads = Vec::new();
    let mut dynamic = None;
    let mut interpreter = None;
    for header in headers.chunks_exact(entry) {
        let (offset, address, size) = if wide {
            (word(header, 8)?, word(header, 16)?, word(header, 32)?)
        } else {
            (word(header, 4)?, word(header, 8)?, word(header, 16)?)
        };
        match kind_of(header)? {
            1 => loads.push((address, offset, size)),
            2 => dynamic = Some((offset, size)),
            3 => interpreter = file.string(offset),
            _ => {}
        }
    }
    let mut links = Links {
        format: Format::Elf,
        libs: Vec::new(),
        rpaths: Vec::new(),
        runpath: false,
        interpreter,
        machine,
    };
    let Some((offset, size)) = dynamic else {
        return Some(links); // a static program
    };
    let size = usize::try_from(size).ok()?.min(1 << 20);
    let entries = file.upto(offset, size)?;
    let step = if wide { 16 } else { 8 };
    let mut strings = None;
    let (mut needed, mut rpath, mut runpath) = (Vec::new(), None, None);
    for pair in entries.chunks_exact(step) {
        let (tag, value) = (word(pair, 0)?, word(pair, step / 2)?);
        match tag {
            0 => break,
            1 => needed.push(value),
            5 => strings = Some(value),
            15 => rpath = Some(value),
            29 => runpath = Some(value),
            _ => {}
        }
    }
    let Some(address) = strings else {
        return Some(links);
    };
    let base = loads.iter().find_map(|(start, offset, size)| {
        let into = address.checked_sub(*start)?;
        (into < *size).then(|| offset.checked_add(into))?
    })?;
    for at in needed.into_iter().take(4096) {
        if let Some(name) = base.checked_add(at).and_then(|o| file.string(o)) {
            links.libs.push(Lib {
                name,
                optional: false,
            });
        }
    }
    links.runpath = runpath.is_some();
    if let Some(text) = runpath
        .or(rpath)
        .and_then(|at| file.string(base.checked_add(at)?))
    {
        links.rpaths = text
            .split(':')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect();
    }
    Some(links)
}

fn pe(file: &mut impl Bytes) -> Option<Links> {
    let dos = file.at(0, 64)?;
    let start = u64::from(u32le(&dos, 60)?);
    let head = file.at(start, 24)?;
    if head[..4] != *b"PE\0\0" {
        return None;
    }
    let machine = u32::from(u16le(&head, 4)?);
    let sections = usize::from(u16le(&head, 6)?).min(96);
    let optional = usize::from(u16le(&head, 20)?);
    let opt = file.at(start + 24, optional)?;
    let (folders, base) = match u16le(&opt, 0)? {
        0x10b => (96, u64::from(u32le(&opt, 28)?)),
        0x20b => (
            112,
            u64::from(u32le(&opt, 24)?) | u64::from(u32le(&opt, 28)?) << 32,
        ),
        _ => return None,
    };
    let table = file.at(start + 24 + optional as u64, sections * 40)?;
    // From an address in memory to a place in the file.
    let place = |address: u32| -> Option<u64> {
        table.chunks_exact(40).find_map(|s| {
            let (size, from) = (u32le(s, 8)?, u32le(s, 12)?);
            let (raw_size, raw) = (u32le(s, 16)?, u32le(s, 20)?);
            let into = address.checked_sub(from)?;
            (into < size.max(raw_size)).then(|| u64::from(raw) + u64::from(into))
        })
    };
    let mut links = Links {
        format: Format::Pe,
        libs: Vec::new(),
        rpaths: Vec::new(),
        runpath: false,
        interpreter: None,
        machine,
    };
    // 1 = imports (20 bytes each, name at 12), 13 = delayed (32 bytes, name at 4).
    for (index, step, name_at, optional) in [(1usize, 20usize, 12usize, false), (13, 32, 4, true)] {
        let Some(address) = u32le(&opt, folders + index * 8).filter(|a| *a != 0) else {
            continue;
        };
        let Some(offset) = place(address) else {
            continue;
        };
        for i in 0..1024u64 {
            let Some(entry) = file.at(offset + i * step as u64, step) else {
                break;
            };
            let Some(mut name) = u32le(&entry, name_at).filter(|n| *n != 0) else {
                break;
            };
            // Old delay tables hold full addresses.
            if optional && u32le(&entry, 0) == Some(0) {
                name = u32::try_from(u64::from(name).saturating_sub(base)).ok()?;
            }
            if let Some(name) = place(name).and_then(|o| file.string(o)) {
                links.libs.push(Lib { name, optional });
            }
        }
    }
    Some(links)
}

/// Builds tiny but valid programs for tests and the demo machine.
#[doc(hidden)]
pub mod make {
    /// A 64-bit Mach-O with nothing but load commands.
    pub fn macho(libs: &[&str], rpaths: &[&str]) -> Vec<u8> {
        let mut commands = Vec::new();
        let mut count = 0u32;
        let mut push = |kind: u32, fixed: usize, text: &str| {
            let len = (fixed + text.len() + 1).next_multiple_of(8);
            let mut c = Vec::new();
            c.extend(kind.to_le_bytes());
            c.extend((len as u32).to_le_bytes());
            c.extend((fixed as u32).to_le_bytes());
            c.resize(fixed, 0);
            c.extend(text.as_bytes());
            c.resize(len, 0);
            commands.extend(c);
            count += 1;
        };
        for lib in libs {
            push(0xc, 24, lib);
        }
        for path in rpaths {
            push(0x8000_001c, 12, path);
        }
        let mut out = Vec::new();
        for word in [
            0xfeed_facf_u32,
            super::ARM64,
            0,
            2,
            count,
            commands.len() as u32,
            0,
            0,
        ] {
            out.extend(word.to_le_bytes());
        }
        out.extend(commands);
        out
    }

    /// A 64-bit little-endian ELF with one segment and a dynamic section.
    pub fn elf(libs: &[&str], runpath: Option<&str>, interpreter: Option<&str>) -> Vec<u8> {
        let mut strings = vec![0u8];
        let mut add = |text: &str| {
            let at = strings.len() as u64;
            strings.extend(text.as_bytes());
            strings.push(0);
            at
        };
        let mut dynamic: Vec<(u64, u64)> = libs.iter().map(|l| (1, add(l))).collect();
        if let Some(path) = runpath {
            dynamic.push((29, add(path)));
        }
        let interp_at = interpreter.map(&mut add);
        let headers = 64 + 56 * 3;
        let dynamic_size = (dynamic.len() + 2) * 16;
        let strings_at = (headers + dynamic_size) as u64;
        dynamic.push((5, strings_at));
        dynamic.push((0, 0));
        let total = strings_at + strings.len() as u64;

        let mut out = vec![0x7f, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        out.extend(3u16.to_le_bytes());
        out.extend(62u16.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend(64u64.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        for half in [64u16, 56, 3, 64, 0, 0] {
            out.extend(half.to_le_bytes());
        }
        let mut segment = |kind: u32, offset: u64, size: u64| {
            out.extend(kind.to_le_bytes());
            out.extend(4u32.to_le_bytes());
            for word in [offset, offset, offset, size, size, 8] {
                out.extend(word.to_le_bytes());
            }
        };
        segment(1, 0, total);
        segment(2, headers as u64, dynamic_size as u64);
        match (interp_at, interpreter) {
            (Some(at), Some(text)) => segment(3, strings_at + at, text.len() as u64 + 1),
            _ => segment(4, 0, 0),
        }
        for (tag, value) in dynamic {
            out.extend(tag.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out.extend(strings);
        out
    }

    /// A 64-bit PE with one section that holds the import table.
    pub fn pe(libs: &[&str]) -> Vec<u8> {
        let rva = 0x1000u32;
        let mut body = vec![0u8; (libs.len() + 1) * 20];
        for (i, lib) in libs.iter().enumerate() {
            let name = rva + body.len() as u32;
            body[i * 20 + 12..i * 20 + 16].copy_from_slice(&name.to_le_bytes());
            body.extend(lib.as_bytes());
            body.push(0);
        }
        let mut out = vec![0u8; 64];
        out[..2].copy_from_slice(b"MZ");
        out[60..64].copy_from_slice(&64u32.to_le_bytes());
        out.extend(b"PE\0\0");
        out.extend(0x8664u16.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend([0; 12]);
        out.extend(240u16.to_le_bytes());
        out.extend([0; 2]);
        let mut optional = vec![0u8; 240];
        optional[..2].copy_from_slice(&0x20bu16.to_le_bytes());
        optional[120..124].copy_from_slice(&rva.to_le_bytes());
        out.extend(optional);
        let raw = (out.len() + 40) as u32;
        let mut section = vec![0u8; 40];
        section[..5].copy_from_slice(b".text");
        for (at, value) in [
            (8, body.len() as u32),
            (12, rva),
            (16, body.len() as u32),
            (20, raw),
        ] {
            section[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        out.extend(section);
        out.extend(body);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(links: &Links) -> Vec<&str> {
        links.libs.iter().map(|l| l.name.as_str()).collect()
    }

    #[test]
    fn three_formats() {
        let file = make::macho(
            &["/usr/lib/libSystem.B.dylib", "@rpath/libx.dylib"],
            &["@loader_path/../lib"],
        );
        let links = read(&mut &file[..]).unwrap();
        assert_eq!(
            names(&links),
            ["/usr/lib/libSystem.B.dylib", "@rpath/libx.dylib"]
        );
        assert_eq!(links.rpaths, ["@loader_path/../lib"]);

        let file = make::elf(
            &["libc.so.6", "libx265.so.199"],
            Some("$ORIGIN/../lib:/opt/x"),
            Some("/lib64/ld-linux-x86-64.so.2"),
        );
        let links = read(&mut &file[..]).unwrap();
        assert_eq!(names(&links), ["libc.so.6", "libx265.so.199"]);
        assert_eq!(links.rpaths, ["$ORIGIN/../lib", "/opt/x"]);
        assert!(links.runpath);
        assert_eq!(
            links.interpreter.as_deref(),
            Some("/lib64/ld-linux-x86-64.so.2")
        );

        let file = make::pe(&["KERNEL32.dll", "x265.dll"]);
        let links = read(&mut &file[..]).unwrap();
        assert_eq!(names(&links), ["KERNEL32.dll", "x265.dll"]);
    }

    #[test]
    fn not_programs() {
        for bytes in [
            &b""[..],
            b"#!/bin/sh\n",
            b"\x7fELF",
            b"MZ",
            b"\xca\xfe\xba\xbe\0\0\0\x41",
        ] {
            assert_eq!(read(&mut &bytes[..]), None);
        }
    }

    /// Flip and cut bytes everywhere; the answer may be wrong, a panic may not.
    #[test]
    fn broken_files_never_panic() {
        let good = [
            make::macho(&["/a/b.dylib", "@rpath/c.dylib"], &["/x"]),
            make::elf(&["a.so", "b.so"], Some("/x"), Some("/ld")),
            make::pe(&["a.dll", "b.dll"]),
        ];
        let mut seed = 1u64;
        for file in &good {
            for _ in 0..30_000 {
                let mut bad = file.clone();
                for _ in 0..=(crate::rng(&mut seed) % 4) {
                    let at = (crate::rng(&mut seed) % bad.len() as u64) as usize;
                    bad[at] = match crate::rng(&mut seed) % 3 {
                        0 => 0xff,
                        1 => 0,
                        _ => crate::rng(&mut seed) as u8,
                    };
                }
                if crate::rng(&mut seed) % 4 == 0 {
                    bad.truncate((crate::rng(&mut seed) % bad.len() as u64) as usize);
                }
                let _ = read(&mut &bad[..]);
            }
        }
    }
}

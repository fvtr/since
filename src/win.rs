//! The few Windows calls that are needed: reading the registry and the event
//! log. Everywhere else these return nothing.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hive {
    Machine,
    User,
}

impl Hive {
    pub fn name(self) -> &'static str {
        match self {
            Hive::Machine => "HKLM",
            Hive::User => "HKCU",
        }
    }
}

/// One entry of the event log.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub at: i64,
    pub id: u32,
    pub data: Vec<String>,
}

#[cfg(windows)]
pub use real::{events, number, subkeys, text, value_names, written};

#[cfg(not(windows))]
pub use none::{events, number, subkeys, text, value_names, written};

#[cfg(not(windows))]
mod none {
    use super::{Hive, Record};

    pub fn text(_: Hive, _: &str, _: &str) -> Option<String> {
        None
    }
    pub fn number(_: Hive, _: &str, _: &str) -> Option<u32> {
        None
    }
    pub fn written(_: Hive, _: &str) -> Option<i64> {
        None
    }
    pub fn subkeys(_: Hive, _: &str) -> Vec<(String, i64)> {
        Vec::new()
    }
    pub fn value_names(_: Hive, _: &str) -> Vec<String> {
        Vec::new()
    }
    pub fn events(_: &str, _: &str, _: i64) -> Vec<Record> {
        Vec::new()
    }
}

#[cfg(windows)]
mod real {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender,
        EvtRenderEventXml, EVT_HANDLE,
    };
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW,
        RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY,
        REG_DWORD, REG_EXPAND_SZ, REG_SZ,
    };

    use super::{Hive, Record};

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by `open` and closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn open(hive: Hive, path: &str) -> Option<Key> {
        let root = match hive {
            Hive::Machine => HKEY_LOCAL_MACHINE,
            Hive::User => HKEY_CURRENT_USER,
        };
        let mut key: HKEY = null_mut();
        // SAFETY: `path` ends with a zero and `key` is a valid place to write.
        let status = unsafe {
            RegOpenKeyExW(
                root,
                wide(path).as_ptr(),
                0,
                KEY_READ | KEY_WOW64_64KEY,
                &raw mut key,
            )
        };
        (status == ERROR_SUCCESS).then_some(Key(key))
    }

    fn value(hive: Hive, path: &str, name: &str) -> Option<(u32, Vec<u8>)> {
        let key = open(hive, path)?;
        let name = wide(name);
        let (mut kind, mut size) = (0u32, 0u32);
        // SAFETY: asks for the size first, then reads that many bytes.
        unsafe {
            if RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null(),
                &raw mut kind,
                null_mut(),
                &raw mut size,
            ) != ERROR_SUCCESS
                || size > 1 << 20
            {
                return None;
            }
            let mut bytes = vec![0u8; size as usize];
            if RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null(),
                &raw mut kind,
                bytes.as_mut_ptr(),
                &raw mut size,
            ) != ERROR_SUCCESS
            {
                return None;
            }
            bytes.truncate(size as usize);
            Some((kind, bytes))
        }
    }

    pub fn text(hive: Hive, path: &str, name: &str) -> Option<String> {
        let (kind, bytes) = value(hive, path, name)?;
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return None;
        }
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0)
            .collect();
        Some(String::from_utf16_lossy(&units))
    }

    pub fn number(hive: Hive, path: &str, name: &str) -> Option<u32> {
        let (kind, bytes) = value(hive, path, name)?;
        (kind == REG_DWORD)
            .then(|| Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)))
            .flatten()
    }

    /// FILETIME counts 100 ns from 1601.
    fn unix(time: FILETIME) -> i64 {
        let ticks = (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime);
        ticks / 10_000_000 - 11_644_473_600
    }

    pub fn written(hive: Hive, path: &str) -> Option<i64> {
        let key = open(hive, path)?;
        let mut time = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        // SAFETY: every out-parameter but the time may be null.
        let status = unsafe {
            RegQueryInfoKeyW(
                key.0,
                null_mut(),
                null_mut(),
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &raw mut time,
            )
        };
        (status == ERROR_SUCCESS).then(|| unix(time))
    }

    pub fn subkeys(hive: Hive, path: &str) -> Vec<(String, i64)> {
        let mut found = Vec::new();
        let Some(key) = open(hive, path) else {
            return found;
        };
        for index in 0..20_000 {
            let mut name = [0u16; 256];
            let mut len = 256u32;
            let mut time = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            // SAFETY: key names are at most 255 characters.
            let status = unsafe {
                RegEnumKeyExW(
                    key.0,
                    index,
                    name.as_mut_ptr(),
                    &raw mut len,
                    null(),
                    null_mut(),
                    null_mut(),
                    &raw mut time,
                )
            };
            if status != ERROR_SUCCESS {
                break;
            }
            let name = String::from_utf16_lossy(&name[..(len as usize).min(256)]);
            found.push((name, unix(time)));
        }
        found
    }

    pub fn value_names(hive: Hive, path: &str) -> Vec<String> {
        let mut found = Vec::new();
        let Some(key) = open(hive, path) else {
            return found;
        };
        for index in 0..5_000 {
            let mut name = vec![0u16; 16_384];
            let mut len = 16_384u32;
            // SAFETY: value names are at most 16,383 characters.
            let status = unsafe {
                RegEnumValueW(
                    key.0,
                    index,
                    name.as_mut_ptr(),
                    &raw mut len,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                break;
            }
            name.truncate(len as usize);
            found.push(String::from_utf16_lossy(&name));
        }
        found
    }

    struct Handle(EVT_HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: a handle from EvtQuery or EvtNext, closed once.
            unsafe { EvtClose(self.0) };
        }
    }

    /// `query` is an unfinished XPath: the time limit and the brackets are
    /// added here. At most 500 records, newest first.
    pub fn events(channel: &str, query: &str, start: i64) -> Vec<Record> {
        let mut found = Vec::new();
        let when = jiff::Timestamp::from_second(start)
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
            .strftime("%Y-%m-%dT%H:%M:%S.000Z");
        let full = format!("{query} and TimeCreated[@SystemTime>='{when}']]]");
        // SAFETY: both strings end with a zero.
        let results = unsafe {
            EvtQuery(
                0 as EVT_HANDLE,
                wide(channel).as_ptr(),
                wide(&full).as_ptr(),
                EvtQueryChannelPath | EvtQueryReverseDirection,
            )
        };
        if results == 0 as EVT_HANDLE {
            return found;
        }
        let results = Handle(results);
        while found.len() < 500 {
            let mut batch = [0 as EVT_HANDLE; 32];
            let mut count = 0u32;
            // SAFETY: room for 32 handles, `count` says how many were written.
            let ok = unsafe {
                EvtNext(
                    results.0,
                    batch.len() as u32,
                    batch.as_mut_ptr(),
                    1000,
                    0,
                    &raw mut count,
                )
            };
            if ok == 0 || count == 0 {
                break;
            }
            for handle in &batch[..count as usize] {
                let handle = Handle(*handle);
                if let Some(record) = render(&handle).and_then(|xml| super::record(&xml)) {
                    found.push(record);
                }
            }
        }
        found
    }

    fn render(event: &Handle) -> Option<String> {
        let mut buffer = vec![0u16; 32 << 10];
        let (mut used, mut properties) = (0u32, 0u32);
        // SAFETY: the size is given in bytes.
        let ok = unsafe {
            EvtRender(
                0 as EVT_HANDLE,
                event.0,
                EvtRenderEventXml,
                (buffer.len() * 2) as u32,
                buffer.as_mut_ptr().cast(),
                &raw mut used,
                &raw mut properties,
            )
        };
        if ok == 0 {
            return None;
        }
        buffer.truncate((used as usize / 2).min(buffer.len()));
        let text = String::from_utf16_lossy(&buffer);
        Some(text.trim_end_matches('\0').to_string())
    }
}

/// Picks the time, the id and the data out of an event's XML.
#[cfg_attr(not(windows), allow(dead_code))]
fn record(xml: &str) -> Option<Record> {
    let time_at = xml.find("SystemTime=")? + 12;
    let time = xml.get(time_at..)?.split(['\'', '"']).next()?;
    let time: jiff::Timestamp = time.parse().ok()?;
    let id_at = xml.find("<EventID")?;
    let id = xml[id_at..].split_once('>')?.1.split('<').next()?;
    let mut data = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<Data") {
        rest = &rest[at + 5..];
        let Some((head, body)) = rest.split_once('>') else {
            break;
        };
        if head.ends_with('/') {
            data.push(String::new());
            continue;
        }
        let Some((value, after)) = body.split_once("</Data>") else {
            break;
        };
        data.push(unescape(value));
        rest = after;
    }
    // Servicing puts its values into its own elements.
    if data.is_empty() {
        for tag in ["PackageIdentifier", "IntendedPackageState"] {
            let open = format!("<{tag}>");
            if let Some(at) = xml.find(&open) {
                let value = xml[at + open.len()..].split('<').next().unwrap_or("");
                data.push(unescape(value));
            }
        }
    }
    Some(Record {
        at: time.as_second(),
        id: id.trim().parse().ok()?,
        data,
    })
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_xml() {
        let xml = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='MsiInstaller'/><EventID Qualifiers='0'>1033</EventID><TimeCreated SystemTime='2026-12-24T14:00:05.1234567Z'/></System><EventData><Data>Tom &amp; Jerry</Data><Data>1.2.3</Data><Data/><Data>0</Data></EventData></Event>";
        let record = record(xml).unwrap();
        assert_eq!(record.id, 1033);
        assert_eq!(record.at, 1_798_120_805);
        assert_eq!(record.data, ["Tom & Jerry", "1.2.3", "", "0"]);
        assert!(super::record("<Event><Data").is_none());
    }
}

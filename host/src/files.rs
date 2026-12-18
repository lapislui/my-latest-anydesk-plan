//! File transfer during a session, both ways, in chunks inside the same TLS connection.
//!
//! Phone -> PC files land in Downloads\Remote Play. PC -> phone files are queued from the PC app
//! and sent a few chunks per loop turn so video and sound keep flowing.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::protocol::FILE_CHUNK;

/// Largest file accepted from the phone.
pub const MAX_INCOMING: u64 = 16 * 1024 * 1024 * 1024;
/// Most phone -> PC files open at once.
const MAX_OPEN: usize = 4;

/// Where files from the phone are saved.
pub fn inbox_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| ".".into());
    home.join("Downloads").join("Remote Play")
}

/// Keeps only a plain file name: no folders, no characters Windows forbids, no reserved names.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    s = s.trim().trim_end_matches(['.', ' ']).to_string();
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4);
    if s.is_empty() || reserved || s.chars().all(|c| c == '.') {
        s = format!("file{}", if s.is_empty() { String::new() } else { format!("_{s}") });
    }
    s.chars().take(150).collect()
}

/// A path in `dir` that doesn't exist yet: "a.txt", then "a (2).txt", "a (3).txt"...
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("some free name")
}

struct Incoming {
    file: File,
    part: PathBuf,
    name: String,
    size: u64,
    written: u64,
}

/// Files coming from the phone.
pub struct Inbox {
    dir: PathBuf,
    open: HashMap<u32, Incoming>,
}

/// What to tell the phone (and the log) about a file from the phone.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub id: u32,
    pub ok: bool,
    pub message: String,
}

impl Inbox {
    pub fn new(dir: PathBuf) -> Inbox {
        Inbox { dir, open: HashMap::new() }
    }

    pub fn start(&mut self, id: u32, size: u64, name: &str) -> Option<Outcome> {
        let fail = |m: String| Some(Outcome { id, ok: false, message: m });
        if size > MAX_INCOMING {
            return fail("file is larger than 16 GB".into());
        }
        if self.open.len() >= MAX_OPEN || self.open.contains_key(&id) {
            return fail("too many files at once; send them one by one".into());
        }
        let name = safe_name(name);
        if let Err(e) = fs::create_dir_all(&self.dir) {
            return fail(format!("could not create {}: {e}", self.dir.display()));
        }
        let part = free_path(&self.dir, &format!("{name}.part"));
        match File::create(&part) {
            Ok(file) => {
                self.open.insert(id, Incoming { file, part, name, size, written: 0 });
                None
            }
            Err(e) => fail(format!("could not save the file: {e}")),
        }
    }

    pub fn data(&mut self, id: u32, data: &[u8]) -> Option<Outcome> {
        let f = self.open.get_mut(&id)?;
        if f.written + data.len() as u64 > f.size {
            return self.abort(id, "phone sent more data than announced");
        }
        if let Err(e) = f.file.write_all(data) {
            return self.abort(id, &format!("could not write the file: {e}"));
        }
        f.written += data.len() as u64;
        None
    }

    pub fn end(&mut self, id: u32) -> Option<Outcome> {
        let f = self.open.get(&id)?;
        if f.written != f.size {
            let m = format!("file arrived incomplete ({} of {} bytes)", f.written, f.size);
            return self.abort(id, &m);
        }
        let f = self.open.remove(&id)?;
        let _ = f.file.sync_all();
        drop(f.file);
        let dest = free_path(&self.dir, &f.name);
        match fs::rename(&f.part, &dest) {
            Ok(()) => Some(Outcome { id, ok: true, message: dest.display().to_string() }),
            Err(e) => Some(Outcome { id, ok: false, message: format!("could not finish saving: {e}") }),
        }
    }

    pub fn abort(&mut self, id: u32, why: &str) -> Option<Outcome> {
        let f = self.open.remove(&id)?;
        drop(f.file);
        let _ = fs::remove_file(&f.part);
        Some(Outcome { id, ok: false, message: why.to_string() })
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        // The phone left mid-transfer: remove the half files.
        let ids: Vec<u32> = self.open.keys().copied().collect();
        for id in ids {
            self.abort(id, "connection ended");
        }
    }
}

/// One piece of a PC -> phone transfer, ready to become a protocol message.
#[derive(Debug, PartialEq, Eq)]
pub enum OutPiece {
    Start { id: u32, size: u64, name: String },
    Data { id: u32, data: Vec<u8> },
    End { id: u32 },
}

struct Outgoing {
    id: u32,
    file: File,
    started: bool,
    size: u64,
    name: String,
}

/// Files going to the phone, one at a time.
#[derive(Default)]
pub struct Outbox {
    queue: VecDeque<Outgoing>,
    next_id: u32,
}

impl Outbox {
    pub fn new() -> Outbox {
        Outbox { queue: VecDeque::new(), next_id: 1 }
    }

    pub fn add(&mut self, path: &Path) -> Result<String, String> {
        let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = safe_name(&path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.queue.push_back(Outgoing { id, file, started: false, size: meta.len(), name: name.clone() });
        Ok(name)
    }

    pub fn cancel(&mut self, id: u32) -> Option<String> {
        let i = self.queue.iter().position(|o| o.id == id)?;
        self.queue.remove(i).map(|o| o.name)
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// The next piece to send, or None when nothing is queued.
    pub fn next_piece(&mut self) -> Option<Result<OutPiece, String>> {
        let cur = self.queue.front_mut()?;
        if !cur.started {
            cur.started = true;
            return Some(Ok(OutPiece::Start { id: cur.id, size: cur.size, name: cur.name.clone() }));
        }
        let mut buf = vec![0u8; FILE_CHUNK];
        match cur.file.read(&mut buf) {
            Ok(0) => {
                let id = cur.id;
                self.queue.pop_front();
                Some(Ok(OutPiece::End { id }))
            }
            Ok(n) => {
                buf.truncate(n);
                Some(Ok(OutPiece::Data { id: cur.id, data: buf }))
            }
            Err(e) => {
                let name = cur.name.clone();
                self.queue.pop_front();
                Some(Err(format!("could not read {name}: {e}")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rph-files-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name("..\\..\\Windows\\evil.dll"), "evil.dll");
        assert_eq!(safe_name("/sdcard/DCIM/a:b?.jpg"), "a_b_.jpg");
        assert_eq!(safe_name("CON.txt"), "file_CON.txt");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name(""), "file");
        assert_eq!(safe_name("photo.jpg. "), "photo.jpg");
    }

    #[test]
    fn receives_files_and_never_overwrites() {
        let dir = tmp("in");
        let mut inbox = Inbox::new(dir.clone());
        assert_eq!(inbox.start(1, 5, "a.txt"), None);
        assert_eq!(inbox.data(1, b"hel"), None);
        assert_eq!(inbox.data(1, b"lo"), None);
        let done = inbox.end(1).unwrap();
        assert!(done.ok, "{done:?}");
        assert_eq!(fs::read(dir.join("a.txt")).unwrap(), b"hello");
        inbox.start(2, 1, "a.txt");
        inbox.data(2, b"x");
        assert!(inbox.end(2).unwrap().ok);
        assert_eq!(fs::read(dir.join("a (2).txt")).unwrap(), b"x");
        // Too much data, and a short file, are rejected and cleaned up.
        inbox.start(3, 1, "b.txt");
        assert!(!inbox.data(3, b"xy").unwrap().ok);
        inbox.start(4, 3, "c.txt");
        inbox.data(4, b"x");
        assert!(!inbox.end(4).unwrap().ok);
        inbox.start(5, 3, "d.txt");
        drop(inbox);
        let left: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(left.len(), 2, "{left:?}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sends_files_in_chunks() {
        let dir = tmp("out");
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.bin");
        fs::write(&p, vec![7u8; FILE_CHUNK + 10]).unwrap();
        let mut out = Outbox::new();
        assert_eq!(out.add(&p).unwrap(), "big.bin");
        assert_eq!(out.next_piece().unwrap().unwrap(), OutPiece::Start { id: 1, size: (FILE_CHUNK + 10) as u64, name: "big.bin".into() });
        let mut total = 0;
        loop {
            match out.next_piece().unwrap().unwrap() {
                OutPiece::Data { data, .. } => total += data.len(),
                OutPiece::End { id } => {
                    assert_eq!(id, 1);
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(total, FILE_CHUNK + 10);
        assert!(out.is_empty());
        assert!(out.add(&dir).is_err());
        fs::remove_dir_all(&dir).ok();
    }
}

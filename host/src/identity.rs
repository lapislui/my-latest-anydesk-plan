//! The host's long-lived identity (TLS certificate + key) and the list of paired phones.
//!
//! Stored in %APPDATA%\RemotePlay on Windows (or $RPH_DATA_DIR if set):
//!   host_cert.der   self-signed certificate the phone pins by its SHA-256 fingerprint
//!   host_key.der    matching private key (PKCS#8)
//!   paired.txt      one line per phone: <sha256 of its secret token, hex> <name>
//! Only token hashes are stored, so a copied paired.txt does not let anyone connect.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ring::digest::{digest, SHA256};

pub struct HostIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
}

impl HostIdentity {
    /// Loads the identity from `dir`, creating a new one on first run.
    pub fn load_or_create(dir: &Path) -> io::Result<HostIdentity> {
        let cert_path = dir.join("host_cert.der");
        let key_path = dir.join("host_key.der");
        if cert_path.exists() && key_path.exists() {
            return Ok(HostIdentity { cert_der: fs::read(cert_path)?, key_der: fs::read(key_path)? });
        }
        fs::create_dir_all(dir)?;
        let generated = rcgen::generate_simple_self_signed(vec!["remote-play-host".to_string()])
            .map_err(|e| io::Error::other(format!("could not create host certificate: {e}")))?;
        let id = HostIdentity {
            cert_der: generated.cert.der().to_vec(),
            key_der: generated.signing_key.serialize_der(),
        };
        write_private(&key_path, &id.key_der)?;
        fs::write(cert_path, &id.cert_der)?;
        Ok(id)
    }

    /// SHA-256 of the certificate, lowercase hex. The phone pins this value.
    pub fn fingerprint(&self) -> String {
        hex(digest(&SHA256, &self.cert_der).as_ref())
    }
}

/// Phones allowed to connect, identified by the hash of their 32-byte secret token.
pub struct PairedDevices {
    path: PathBuf,
    entries: Vec<(String, String)>, // (token hash hex, name)
}

impl PairedDevices {
    pub fn load(dir: &Path) -> io::Result<PairedDevices> {
        let path = dir.join("paired.txt");
        let mut entries = Vec::new();
        match fs::read_to_string(&path) {
            Ok(text) => {
                for line in text.lines() {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    let (hash, name) = line.split_once(' ').unwrap_or((line, "phone"));
                    if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                        entries.push((hash.to_ascii_lowercase(), name.to_string()));
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(PairedDevices { path, entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Names in pairing order (index = position for `remove`).
    pub fn names(&self) -> Vec<String> {
        self.entries.iter().map(|(_, n)| n.clone()).collect()
    }

    /// (id, name) in pairing order. The id is the token's hash, which is safe to show and store.
    pub fn list(&self) -> &[(String, String)] {
        &self.entries
    }

    /// Forgets the phone with this id. Returns false if there is none.
    pub fn remove_id(&mut self, id: &str) -> io::Result<bool> {
        match self.entries.iter().position(|(h, _)| h == id) {
            Some(i) => self.remove(i),
            None => Ok(false),
        }
    }

    /// Adds a phone by its id, as listed by `list` (moving phones between stores).
    pub fn add_id(&mut self, id: &str, name: &str) -> io::Result<()> {
        let id = id.to_ascii_lowercase();
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::other("bad device id"));
        }
        if self.entries.iter().any(|(h, _)| *h == id) {
            return Ok(());
        }
        self.entries.push((id, clean_name(name)));
        self.save()
    }

    /// Forgets one phone. Returns false if `index` is out of range.
    pub fn remove(&mut self, index: usize) -> io::Result<bool> {
        if index >= self.entries.len() {
            return Ok(false);
        }
        self.entries.remove(index);
        self.save()?;
        Ok(true)
    }

    /// Returns the phone's name if `token` belongs to a paired phone.
    pub fn find(&self, token: &[u8]) -> Option<&str> {
        let h = token_id(token);
        // Compare every entry in full so timing does not reveal which entry was close.
        let mut found = None;
        for (hash, name) in &self.entries {
            if constant_time_eq(hash.as_bytes(), h.as_bytes()) {
                found = Some(name.as_str());
            }
        }
        found
    }

    pub fn add(&mut self, token: &[u8], name: &str) -> io::Result<()> {
        self.entries.push((token_id(token), clean_name(name)));
        self.save()
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.entries.clear();
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let mut text = String::from("# Remote Play paired phones: <sha256 of token> <name>\n");
        for (hash, name) in &self.entries {
            text.push_str(hash);
            text.push(' ');
            text.push_str(name);
            text.push('\n');
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_private(&self.path, text.as_bytes())
    }
}

/// A device's id: the hash of its secret token.
pub fn token_id(token: &[u8]) -> String {
    hex(digest(&SHA256, token).as_ref())
}

fn clean_name(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    match clean.trim() {
        "" => "phone".to_string(),
        c => c.to_string(),
    }
}

/// Default data folder: %APPDATA%\RemotePlay on Windows, ~/.config/remote-play elsewhere.
/// RPH_DATA_DIR overrides it (used by tests).
pub fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("RPH_DATA_DIR") {
        return PathBuf::from(d);
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("RemotePlay");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".config").join("remote-play")
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Writes a file only the current user should read. On Windows, files under %APPDATA% already
/// inherit a per-user ACL; on Unix we set mode 0600.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    fs::write(path, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rph-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn identity_is_created_once_and_reused() {
        let d = temp_dir("identity");
        let a = HostIdentity::load_or_create(&d).unwrap();
        let b = HostIdentity::load_or_create(&d).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.fingerprint().len(), 64);
    }

    #[test]
    fn paired_devices_roundtrip_and_reject_unknown() {
        let d = temp_dir("paired");
        let mut p = PairedDevices::load(&d).unwrap();
        assert_eq!(p.len(), 0);
        p.add(&[7u8; 32], "Galaxy A31\n").unwrap();
        let p = PairedDevices::load(&d).unwrap();
        assert_eq!(p.find(&[7u8; 32]), Some("Galaxy A31"));
        assert_eq!(p.find(&[8u8; 32]), None);
        let raw = fs::read_to_string(d.join("paired.txt")).unwrap();
        assert!(!raw.contains("0707"), "token itself must not be stored");

        let mut p = PairedDevices::load(&d).unwrap();
        p.add(&[9u8; 32], "Tablet").unwrap();
        assert_eq!(p.names(), vec!["Galaxy A31", "Tablet"]);
        assert!(p.remove(0).unwrap());
        assert!(!p.remove(5).unwrap());
        let p = PairedDevices::load(&d).unwrap();
        assert_eq!(p.names(), vec!["Tablet"]);
        assert_eq!(p.find(&[7u8; 32]), None);
    }

    #[test]
    fn hex_and_compare() {
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}

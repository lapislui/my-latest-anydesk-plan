//! Accounts for unattended access: a username with a fixed 6-digit PIN or a password.
//!
//! Stored in accounts.json next to the host key. Only SRP verifiers are stored (see srp.rs), never
//! the PIN or password, so a copied file can't be used to log in.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::srp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Exactly 6 digits.
    Pin,
    /// 8 characters or more.
    Password,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub user: String,
    pub kind: Kind,
    /// Hex.
    salt: String,
    /// Hex, 256 bytes.
    verifier: String,
}

impl Account {
    pub fn salt(&self) -> Vec<u8> {
        from_hex(&self.salt)
    }
    pub fn verifier(&self) -> Vec<u8> {
        from_hex(&self.verifier)
    }
}

/// What the PC app shows (no salts or verifiers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub user: String,
    pub kind: Kind,
}

pub struct Accounts {
    path: PathBuf,
    list: Vec<Account>,
}

pub fn check_user(user: &str) -> Result<String, String> {
    let u = user.trim();
    if u.is_empty() || u.len() > 32 || !u.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err("Username: 1 to 32 letters, digits, dots, dashes or underscores".into());
    }
    Ok(u.to_string())
}

pub fn check_secret(kind: Kind, secret: &str) -> Result<(), String> {
    match kind {
        Kind::Pin if secret.len() == 6 && secret.bytes().all(|b| b.is_ascii_digit()) => Ok(()),
        Kind::Pin => Err("The PIN must be exactly 6 digits".into()),
        Kind::Password if secret.chars().count() >= 8 && secret.len() <= 128 => Ok(()),
        Kind::Password => Err("The password must be 8 to 128 characters".into()),
    }
}

impl Accounts {
    pub fn load(dir: &Path) -> io::Result<Accounts> {
        let path = dir.join("accounts.json");
        let list = match fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| io::Error::other(format!("accounts.json: {e}")))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        Ok(Accounts { path, list })
    }

    pub fn list(&self) -> Vec<AccountInfo> {
        self.list.iter().map(|a| AccountInfo { user: a.user.clone(), kind: a.kind }).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn find(&self, user: &str) -> Option<&Account> {
        self.list.iter().find(|a| a.user.eq_ignore_ascii_case(user.trim()))
    }

    /// The accounts as stored: verifiers, never PINs or passwords.
    pub fn all(&self) -> &[Account] {
        &self.list
    }

    /// Adds an account taken from another store, unless the name is in use.
    pub fn import(&mut self, account: Account) -> io::Result<()> {
        if check_user(&account.user).is_err() || self.find(&account.user).is_some() {
            return Ok(());
        }
        self.list.push(account);
        self.save()
    }

    /// Adds an account, or replaces the PIN/password of an existing one with the same name.
    pub fn set(&mut self, user: &str, kind: Kind, secret: &str) -> Result<(), String> {
        let user = check_user(user)?;
        check_secret(kind, secret)?;
        let salt = srp::random_bytes::<{ srp::SALT_LEN }>();
        let verifier = srp::verifier(&user, secret, &salt);
        self.list.retain(|a| !a.user.eq_ignore_ascii_case(&user));
        self.list.push(Account { user, kind, salt: hex(&salt), verifier: hex(&verifier) });
        self.save().map_err(|e| format!("could not save accounts: {e}"))
    }

    pub fn remove(&mut self, user: &str) -> Result<(), String> {
        self.list.retain(|a| !a.user.eq_ignore_ascii_case(user.trim()));
        self.save().map_err(|e| format!("could not save accounts: {e}"))
    }

    pub(crate) fn save(&self) -> io::Result<()> {
        if let Some(d) = self.path.parent() {
            fs::create_dir_all(d)?;
        }
        let text = serde_json::to_string_pretty(&self.list).map_err(io::Error::other)?;
        fs::write(&self.path, text)
    }
}

/// Wrong PINs per account allowed within `LOCK_WINDOW`, from any address, before the account is
/// locked for the rest of that window. Stops anyone working through the 1,000,000 possible PINs.
pub const LOCK_LIMIT: usize = 10;
pub const LOCK_WINDOW: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub struct Lockout {
    failures: HashMap<String, Vec<Instant>>,
}

impl Lockout {
    pub fn locked(&mut self, user: &str, now: Instant) -> bool {
        let list = self.failures.entry(user.to_lowercase()).or_default();
        list.retain(|t| now.duration_since(*t) < LOCK_WINDOW);
        list.len() >= LOCK_LIMIT
    }
    pub fn failed(&mut self, user: &str, now: Instant) {
        self.failures.entry(user.to_lowercase()).or_default().push(now);
    }
    pub fn succeeded(&mut self, user: &str) {
        self.failures.remove(&user.to_lowercase());
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn from_hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_store_only_verifiers() {
        let dir = std::env::temp_dir().join(format!("rph-acc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut a = Accounts::load(&dir).unwrap();
        assert!(a.set("keval", Kind::Pin, "12345").is_err());
        assert!(a.set("keval", Kind::Pin, "12345a").is_err());
        assert!(a.set("bad name", Kind::Pin, "123456").is_err());
        assert!(a.set("work", Kind::Password, "short").is_err());
        a.set("keval", Kind::Pin, "123456").unwrap();
        a.set("work", Kind::Password, "correct horse").unwrap();
        a.set("Keval", Kind::Pin, "654321").unwrap(); // replaces, case-insensitive
        let text = fs::read_to_string(dir.join("accounts.json")).unwrap();
        assert!(!text.contains("654321") && !text.contains("correct horse"));
        let b = Accounts::load(&dir).unwrap();
        assert_eq!(b.list().len(), 2);
        let acc = b.find("KEVAL").unwrap();
        assert_eq!(acc.verifier(), srp::verifier("keval", "654321", &acc.salt()).to_vec());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lockout_after_ten_wrong_pins() {
        let mut l = Lockout::default();
        let t = Instant::now();
        for _ in 0..LOCK_LIMIT {
            assert!(!l.locked("me", t));
            l.failed("Me", t);
        }
        assert!(l.locked("me", t));
        assert!(!l.locked("me", t + LOCK_WINDOW + Duration::from_secs(1)));
    }
}

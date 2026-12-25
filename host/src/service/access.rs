//! Who each device and account belongs to, and which devices may use the lock screen and admin
//! prompts. Kept by the service in access.json, in a folder only administrators can open.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::Device;

pub const ACCESS_FILE: &str = "access.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Windows user (SID) who paired it.
    pub owner: String,
    /// May use the lock screen and admin prompts, and so every user's session.
    #[serde(default)]
    pub full: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    /// By device id.
    devices: HashMap<String, Entry>,
    /// Account name in lower case -> SID.
    accounts: HashMap<String, String>,
}

pub struct Access {
    path: PathBuf,
    data: Data,
}

impl Access {
    pub fn load(dir: &Path) -> io::Result<Access> {
        let path = dir.join(ACCESS_FILE);
        let data = match fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| io::Error::other(format!("access.json: {e}")))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(e),
        };
        Ok(Access { path, data })
    }

    pub fn save(&self) -> io::Result<()> {
        let text = serde_json::to_string_pretty(&self.data).map_err(io::Error::other)?;
        // In one step: half a file would keep the service from starting.
        let new = self.path.with_extension("new");
        fs::write(&new, text)?;
        fs::rename(new, &self.path)
    }

    pub fn device(&self, id: &str) -> Option<&Entry> {
        self.data.devices.get(id)
    }

    pub fn is_full(&self, id: &str) -> bool {
        self.device(id).is_some_and(|e| e.full)
    }

    pub fn owns_device(&self, sid: &str, id: &str) -> bool {
        self.device(id).is_some_and(|e| e.owner == sid)
    }

    pub fn set_device(&mut self, id: &str, owner: &str, full: bool) {
        self.data.devices.insert(id.to_string(), Entry { owner: owner.into(), full });
    }

    /// False if the device isn't known.
    pub fn set_full(&mut self, id: &str, on: bool) -> bool {
        match self.data.devices.get_mut(id) {
            Some(e) => {
                e.full = on;
                true
            }
            None => false,
        }
    }

    pub fn forget_device(&mut self, id: &str) {
        self.data.devices.remove(id);
    }

    pub fn account_owner(&self, user: &str) -> Option<&str> {
        self.data.accounts.get(&user.trim().to_lowercase()).map(String::as_str)
    }

    pub fn set_account(&mut self, user: &str, owner: &str) {
        self.data.accounts.insert(user.trim().to_lowercase(), owner.into());
    }

    pub fn forget_account(&mut self, user: &str) {
        self.data.accounts.remove(&user.trim().to_lowercase());
    }

    /// Whether a device that proved who it is may connect while `current` is signed in with the
    /// PC app running (None: nobody). A new device is written down as belonging to the owner of
    /// the account it used, or else to the user who just paired or accepted it.
    pub fn admits(&mut self, device: &Device, current: Option<&str>) -> bool {
        if self.device(&device.id).is_none() {
            let owner = match &device.account {
                Some(user) => self.account_owner(user),
                None => current,
            };
            let Some(owner) = owner.map(str::to_string) else { return false };
            self.set_device(&device.id, &owner, false);
        }
        let e = &self.data.devices[&device.id];
        e.full || current == Some(e.owner.as_str())
    }

    /// Drops devices that are no longer paired (accepted once without "remember").
    pub fn keep_only(&mut self, paired: &[(String, String)]) {
        self.data.devices.retain(|id, _| paired.iter().any(|(p, _)| p == id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access() -> Access {
        Access { path: PathBuf::new(), data: Data::default() }
    }
    fn device(id: &str, account: Option<&str>) -> Device {
        Device { id: id.into(), account: account.map(str::to_string) }
    }

    #[test]
    fn a_new_device_reaches_only_the_user_who_paired_it() {
        let mut a = access();
        assert!(!a.admits(&device("p", None), None), "nobody there to pair it");
        assert!(a.admits(&device("p", None), Some("anna")));
        assert!(!a.is_full("p"));
        assert!(!a.admits(&device("p", None), Some("ben")));
        assert!(!a.admits(&device("p", None), None), "sign-in screen needs permission");
        assert!(a.set_full("p", true));
        assert!(a.admits(&device("p", None), None));
        assert!(a.admits(&device("p", None), Some("ben")));
    }

    #[test]
    fn an_account_login_belongs_to_the_accounts_owner_not_to_who_is_signed_in() {
        let mut a = access();
        a.set_account("Anna.PC", "anna");
        assert!(!a.admits(&device("x", Some("anna.pc")), Some("ben")));
        assert!(!a.admits(&device("x", None), Some("ben")), "and stays that way");
        assert!(a.admits(&device("x", None), Some("anna")));
        assert!(!a.admits(&device("y", Some("nobody")), Some("ben")));
    }

    #[test]
    fn survives_saving_and_forgets_unpaired_devices() {
        let dir = std::env::temp_dir().join(format!("rph-access-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut a = Access::load(&dir).unwrap();
        a.set_device("one", "anna", true);
        a.set_device("two", "anna", false);
        a.keep_only(&[("one".into(), "Phone".into())]);
        a.save().unwrap();
        let b = Access::load(&dir).unwrap();
        assert!(b.is_full("one") && b.owns_device("anna", "one") && !b.owns_device("ben", "one"));
        assert!(b.device("two").is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}

//! The PC app's view of paired devices and accounts, wherever they are kept: in the user's own
//! folder, or in the service's when that is on.

use super::DeviceInfo;
use crate::accounts::{AccountInfo, Accounts, Kind};
use crate::identity::{data_dir, PairedDevices};

#[cfg(windows)]
use super::{client::ask, setup, Reply, Request};

#[cfg(windows)]
macro_rules! via_service {
    ($request:expr, $kind:path) => {
        if setup::is_registered() {
            return match ask($request)? {
                $kind(list) => Ok(list),
                _ => Err("unexpected answer from the Remote Play service".into()),
            };
        }
    };
}
#[cfg(not(windows))]
macro_rules! via_service {
    ($request:expr, $kind:path) => {};
}

fn local_devices(d: &PairedDevices) -> Vec<DeviceInfo> {
    d.list().iter().map(|(id, name)| DeviceInfo { id: id.clone(), name: name.clone(), full: false }).collect()
}

pub fn devices() -> Result<Vec<DeviceInfo>, String> {
    via_service!(Request::ListDevices, Reply::Devices);
    PairedDevices::load(&data_dir()).map(|d| local_devices(&d)).map_err(|e| e.to_string())
}

pub fn remove_device(id: &str) -> Result<Vec<DeviceInfo>, String> {
    via_service!(Request::RemoveDevice { id: id.into() }, Reply::Devices);
    let mut d = PairedDevices::load(&data_dir()).map_err(|e| e.to_string())?;
    d.remove_id(id).map_err(|e| e.to_string())?;
    Ok(local_devices(&d))
}

pub fn accounts() -> Result<Vec<AccountInfo>, String> {
    via_service!(Request::ListAccounts, Reply::Accounts);
    Accounts::load(&data_dir()).map(|a| a.list()).map_err(|e| e.to_string())
}

pub fn set_account(user: &str, kind: Kind, secret: &str) -> Result<Vec<AccountInfo>, String> {
    via_service!(Request::SetAccount { user: user.into(), kind, secret: secret.into() }, Reply::Accounts);
    let mut a = Accounts::load(&data_dir()).map_err(|e| e.to_string())?;
    a.set(user, kind, secret)?;
    Ok(a.list())
}

pub fn remove_account(user: &str) -> Result<Vec<AccountInfo>, String> {
    via_service!(Request::RemoveAccount { user: user.into() }, Reply::Accounts);
    let mut a = Accounts::load(&data_dir()).map_err(|e| e.to_string())?;
    a.remove(user)?;
    Ok(a.list())
}

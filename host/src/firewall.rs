//! Windows Firewall rule management, so the user never types firewall commands.
//!
//! On startup the host checks for its rule. If it is missing, it relaunches itself with
//! `--setup-firewall` through Windows' normal "Do you want to allow this app…" (UAC) prompt.
//! That elevated copy removes any older rule on our port and adds one scoped to:
//!   this program only, TCP on our port, Private networks only, and remote addresses limited to
//!   the home network and Tailscale, or (when the router port is on) any address.
//!
//! Windows usually files ZeroTier and Radmin VPN networks under Public, where that rule doesn't
//! apply. Making them Private would open the PC's other shares to everyone on the VPN, so each
//! connected VPN gets its own rule instead: any profile, but only this program and port, only
//! at the PC's address on that VPN, and only from that VPN's address range.

#[cfg_attr(not(windows), allow(dead_code))]
pub const RULE_NAME: &str = "Remote Play host";
/// Second rule: UDP on the same port, home network and Tailscale only, so phones can find
/// this PC by its ID.
#[cfg_attr(not(windows), allow(dead_code))]
pub const FIND_RULE_NAME: &str = "Remote Play host (find by ID)";

/// Rules for VPNs other than Tailscale, one TCP and one UDP (find by ID) per VPN network.
#[cfg_attr(not(windows), allow(dead_code))]
pub const VPN_RULE_NAME: &str = "Remote Play host (VPN)";

use crate::config::Routes;
use crate::vpn::{self, Vpn};

/// Marker stored in the rule's description so we can tell which routes it allows.
#[cfg_attr(not(windows), allow(dead_code))]
fn scope_tag(routes: Routes) -> String {
    format!("rph-routes3:{}", routes.code())
}

/// Marker in a VPN rule's description: which VPN network it is for.
#[cfg_attr(not(windows), allow(dead_code))]
fn vpn_tag(v: &Vpn) -> String {
    format!("rph-vpn:{}:{}:{}", v.name, v.ip, v.subnet())
}

#[cfg(windows)]
mod imp {
    use super::{scope_tag, vpn_tag, Routes, Vpn, FIND_RULE_NAME, RULE_NAME, VPN_RULE_NAME};
    use std::process::{Command, Stdio};

    fn powershell(script: &str) -> std::io::Result<std::process::Output> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000; // no flashing console from the PC app
        Command::new(powershell_exe())
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    }

    /// By its full path: the service runs this as SYSTEM, and folders in PATH can be open to users.
    fn powershell_exe() -> std::path::PathBuf {
        match crate::service::win::system_dir() {
            Ok(d) => d.join(r"WindowsPowerShell\v1.0\powershell.exe"),
            Err(_) => r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
        }
    }

    /// Single-quoted PowerShell string literal.
    fn ps_quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', "''"))
    }

    fn exe_path() -> Result<String, String> {
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .map_err(|e| format!("cannot find own path: {e}"))
    }

    /// True if our rule exists, is enabled, and points at this exe and port, and every VPN in
    /// `vpns` has its rules. (All rules are always written together, for the same exe and port.)
    pub fn rule_ok(port: u16, routes: Routes, vpns: &[Vpn]) -> bool {
        let Ok(exe) = exe_path() else { return false };
        let vpn_checks: String = vpns
            .iter()
            .map(|v| format!("if (@($v | Where-Object {{ $_ -eq {} }}).Count -lt 2) {{ exit 1 }}; ", ps_quote(&vpn_tag(v))))
            .collect();
        let script = format!(
            "$r = Get-NetFirewallRule -DisplayName {name} -ErrorAction SilentlyContinue | Where-Object {{ $_.Enabled -eq 'True' }}; \
             if (-not $r -or @($r).Count -ne 1 -or $r.Description -ne '{tag}') {{ exit 1 }}; \
             $app = ($r | Get-NetFirewallApplicationFilter).Program; \
             $port = ($r | Get-NetFirewallPortFilter).LocalPort; \
             $f = Get-NetFirewallRule -DisplayName {find} -ErrorAction SilentlyContinue; if (-not $f) {{ exit 1 }}; \
             $v = @(Get-NetFirewallRule -DisplayName {vpn} -ErrorAction SilentlyContinue | Where-Object {{ $_.Enabled -eq 'True' }} | ForEach-Object {{ $_.Description }}); {vpn_checks}\
             if ($app -ieq {exe} -and \"$port\" -eq '{port}') {{ exit 0 }} else {{ exit 1 }}",
            find = ps_quote(FIND_RULE_NAME),
            vpn = ps_quote(VPN_RULE_NAME),
            name = ps_quote(RULE_NAME),
            exe = ps_quote(&exe),
            tag = scope_tag(routes),
        );
        matches!(powershell(&script), Ok(o) if o.status.success())
    }

    /// Runs elevated: replaces any rule on our port with the scoped one.
    pub fn install(port: u16, routes: Routes, vpns: &[Vpn]) -> Result<(), String> {
        let exe = exe_path()?;
        let vpn_rules: String = vpns
            .iter()
            .flat_map(|v| ["TCP", "UDP"].map(|protocol| (v, protocol)))
            .map(|(v, protocol)| {
                format!(
                    "; New-NetFirewallRule -DisplayName {name} -Direction Inbound -Action Allow -Protocol {protocol} -LocalPort {port} \
                       -Program {exe} -Profile Any -LocalAddress {ip} -RemoteAddress {subnet} -Description {tag} | Out-Null",
                    name = ps_quote(VPN_RULE_NAME),
                    exe = ps_quote(&exe),
                    ip = v.ip,
                    subnet = v.subnet(),
                    tag = ps_quote(&vpn_tag(v)),
                )
            })
            .collect();
        // Only the address ranges of the routes the user allowed.
        let remote = routes.firewall_remote();
        // The service takes the port from the app without a Windows prompt, so it must not remove
        // other programs' rules on that port.
        let clear_port = if crate::service::is_service_process() {
            String::new()
        } else {
            format!("Get-NetFirewallPortFilter -Protocol TCP | Where-Object {{ $_.LocalPort -eq '{port}' }} | Get-NetFirewallRule | Remove-NetFirewallRule; ")
        };
        let script = format!(
            "$ErrorActionPreference = 'Stop'; \
             Get-NetFirewallRule -DisplayName {name} -ErrorAction SilentlyContinue | Remove-NetFirewallRule; \
             {clear_port}\
             New-NetFirewallRule -DisplayName {name} -Direction Inbound -Action Allow -Protocol TCP -LocalPort {port} \
               -Program {exe} -Profile Private -RemoteAddress {remote} -Description '{tag}' | Out-Null; \
             Get-NetFirewallRule -DisplayName {find},{vpn} -ErrorAction SilentlyContinue | Remove-NetFirewallRule; \
             New-NetFirewallRule -DisplayName {find} -Direction Inbound -Action Allow -Protocol UDP -LocalPort {port} \
               -Program {exe} -Profile Private -RemoteAddress LocalSubnet,100.64.0.0/10,fd7a:115c:a1e0::/48 | Out-Null{vpn_rules}",
            name = ps_quote(RULE_NAME),
            vpn = ps_quote(VPN_RULE_NAME),
            find = ps_quote(FIND_RULE_NAME),
            exe = ps_quote(&exe),
            tag = scope_tag(routes),
        );
        let out = powershell(&script).map_err(|e| format!("could not run PowerShell: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    /// Shows the Windows permission prompt and runs `install` in an elevated copy of the host.
    pub fn request_install(port: u16, routes: Routes) -> Result<(), String> {
        let exe = exe_path()?;
        let script = format!(
            "try {{ $p = Start-Process -FilePath {exe} -ArgumentList '--setup-firewall','--port','{port}','--firewall-scope','{scope}' -Verb RunAs -Wait -PassThru -WindowStyle Hidden; exit $p.ExitCode }} catch {{ exit 5 }}",
            exe = ps_quote(&exe),
            scope = routes.code(),
        );
        let out = powershell(&script).map_err(|e| format!("could not run PowerShell: {e}"))?;
        match out.status.code() {
            Some(0) => Ok(()),
            Some(5) => Err("permission was declined".into()),
            other => Err(format!("firewall setup exited with {other:?}")),
        }
    }

    /// (Adapter, network name) of connected networks Windows treats as Public (our main rule does
    /// not apply there).
    pub fn public_networks() -> Vec<(String, String)> {
        let script = "Get-NetConnectionProfile | Where-Object { $_.NetworkCategory -eq 'Public' } | ForEach-Object { $_.InterfaceAlias + \"`t\" + $_.Name }";
        match powershell(script) {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().split_once('\t'))
                .map(|(adapter, name)| (adapter.to_string(), name.to_string()))
                .collect(),
            _ => Vec::new(),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Routes, Vpn};
    pub fn rule_ok(_port: u16, _routes: Routes, _vpns: &[Vpn]) -> bool {
        true
    }
    pub fn install(_port: u16, _routes: Routes, _vpns: &[Vpn]) -> Result<(), String> {
        Err("firewall setup is only needed on Windows".into())
    }
    pub fn request_install(_port: u16, _routes: Routes) -> Result<(), String> {
        Ok(())
    }
    pub fn public_networks() -> Vec<(String, String)> {
        Vec::new()
    }
}

/// Runs in the elevated copy: writes the rules for the chosen routes and the VPNs in use.
pub fn install(port: u16, routes: Routes) -> Result<(), String> {
    let vpns = if routes.vpn { vpn::detect() } else { Vec::new() };
    imp::install(port, routes, &vpns)
}

/// Called on startup and when a VPN appears. Never fatal: reports what to do through `log` if
/// something is off.
pub fn ensure(port: u16, routes: Routes, vpns: &[Vpn], log: &dyn Fn(String)) {
    if !imp::rule_ok(port, routes, vpns) {
        if !crate::service::is_service_process() {
            log("updating the firewall rule: click Yes on the Windows prompt".into());
        }
        // The Windows service already has the rights; the app has to ask for them.
        let result = if crate::service::is_service_process() { imp::install(port, routes, vpns) } else { imp::request_install(port, routes) };
        match result {
            Ok(()) if imp::rule_ok(port, routes, vpns) => {
                log(format!("firewall rule set: this program only, Private networks, allowing {routes}"));
                for v in vpns {
                    log(format!("firewall rule set for {}: this program only, from {}", v.name, v.subnet()));
                }
            }
            Ok(()) => log("warning: firewall rule could not be confirmed; if the phone cannot connect, restart Remote Play".into()),
            Err(e) => log(format!("warning: firewall rule not added ({e}); the phone may not be able to connect. Restart Remote Play to try again")),
        }
    }
    for (adapter, name) in imp::public_networks() {
        if vpns.iter().any(|v| v.adapter == adapter) {
            continue; // has a rule of its own that covers Public
        }
        log(format!(
            "warning: Windows treats network '{name}' as Public, so the phone cannot connect over it. \
             Fix: Settings > Network & internet > Wi-Fi > {name} > Network profile type > Private"
        ));
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Writes real firewall rules, so it only runs on GitHub's (elevated, throw-away) machines.
    #[test]
    fn writes_and_recognises_vpn_rules() {
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let vpn = |name, ip: &str, prefix| Vpn { name, phone: false, ip: ip.parse().unwrap(), prefix, adapter: name.into() };
        let zerotier = vpn("ZeroTier", "10.147.17.5", 24);
        let radmin = vpn("Radmin VPN", "26.10.20.30", 8);
        let routes = Routes::from_code("lt");
        imp::install(47955, routes, std::slice::from_ref(&zerotier)).unwrap();
        assert!(imp::rule_ok(47955, routes, &[]));
        assert!(imp::rule_ok(47955, routes, std::slice::from_ref(&zerotier)));
        assert!(!imp::rule_ok(47955, routes, &[zerotier.clone(), radmin.clone()]));
        imp::install(47955, routes, &[zerotier.clone(), radmin.clone()]).unwrap();
        assert!(imp::rule_ok(47955, routes, &[zerotier.clone(), radmin]));
        // Turning VPN connections off removes the VPN rules.
        imp::install(47955, Routes::from_code("l"), &[]).unwrap();
        assert!(!imp::rule_ok(47955, Routes::from_code("l"), &[zerotier]));
    }
}

//! Windows Firewall rule management, so the user never types firewall commands.
//!
//! On startup the host checks for its rule. If it is missing, it relaunches itself with
//! `--setup-firewall` through Windows' normal "Do you want to allow this app…" (UAC) prompt.
//! That elevated copy removes any older rule on our port and adds one scoped to:
//!   this program only, TCP on our port, Private networks only, and remote addresses limited to
//!   the home network and Tailscale, or (when the router port is on) any address.

#[cfg_attr(not(windows), allow(dead_code))]
pub const RULE_NAME: &str = "Remote Play host";

/// Marker stored in the rule's description so we can tell which scope it has.
#[cfg_attr(not(windows), allow(dead_code))]
fn scope_tag(internet: bool) -> &'static str {
    if internet {
        "rph-scope:any"
    } else {
        "rph-scope:home"
    }
}

#[cfg(windows)]
mod imp {
    use super::{scope_tag, RULE_NAME};
    use std::process::{Command, Stdio};

    fn powershell(script: &str) -> std::io::Result<std::process::Output> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000; // no flashing console from the PC app
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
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

    /// True if our rule exists, is enabled, and points at this exe and port.
    pub fn rule_ok(port: u16, internet: bool) -> bool {
        let Ok(exe) = exe_path() else { return false };
        let script = format!(
            "$r = Get-NetFirewallRule -DisplayName {name} -ErrorAction SilentlyContinue | Where-Object {{ $_.Enabled -eq 'True' }}; \
             if (-not $r -or @($r).Count -ne 1 -or $r.Description -ne '{tag}') {{ exit 1 }}; \
             $app = ($r | Get-NetFirewallApplicationFilter).Program; \
             $port = ($r | Get-NetFirewallPortFilter).LocalPort; \
             if ($app -ieq {exe} -and \"$port\" -eq '{port}') {{ exit 0 }} else {{ exit 1 }}",
            name = ps_quote(RULE_NAME),
            exe = ps_quote(&exe),
            tag = scope_tag(internet),
        );
        matches!(powershell(&script), Ok(o) if o.status.success())
    }

    /// Runs elevated: replaces any rule on our port with the scoped one.
    pub fn install(port: u16, internet: bool) -> Result<(), String> {
        let exe = exe_path()?;
        // Home network + Tailscale only, unless the router forwards the port from the internet.
        let remote = if internet { "Any" } else { "LocalSubnet,100.64.0.0/10,fd7a:115c:a1e0::/48" };
        let script = format!(
            "$ErrorActionPreference = 'Stop'; \
             Get-NetFirewallRule -DisplayName {name} -ErrorAction SilentlyContinue | Remove-NetFirewallRule; \
             Get-NetFirewallPortFilter -Protocol TCP | Where-Object {{ $_.LocalPort -eq '{port}' }} | Get-NetFirewallRule | Remove-NetFirewallRule; \
             New-NetFirewallRule -DisplayName {name} -Direction Inbound -Action Allow -Protocol TCP -LocalPort {port} \
               -Program {exe} -Profile Private -RemoteAddress {remote} -Description '{tag}' | Out-Null",
            name = ps_quote(RULE_NAME),
            exe = ps_quote(&exe),
            tag = scope_tag(internet),
        );
        let out = powershell(&script).map_err(|e| format!("could not run PowerShell: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    /// Shows the Windows permission prompt and runs `install` in an elevated copy of the host.
    pub fn request_install(port: u16, internet: bool) -> Result<(), String> {
        let exe = exe_path()?;
        let script = format!(
            "try {{ $p = Start-Process -FilePath {exe} -ArgumentList '--setup-firewall','--port','{port}','--firewall-scope','{scope}' -Verb RunAs -Wait -PassThru -WindowStyle Hidden; exit $p.ExitCode }} catch {{ exit 5 }}",
            exe = ps_quote(&exe),
            scope = if internet { "any" } else { "home" },
        );
        let out = powershell(&script).map_err(|e| format!("could not run PowerShell: {e}"))?;
        match out.status.code() {
            Some(0) => Ok(()),
            Some(5) => Err("permission was declined".into()),
            other => Err(format!("firewall setup exited with {other:?}")),
        }
    }

    /// Names of connected networks Windows treats as Public (our rule does not apply there).
    pub fn public_networks() -> Vec<String> {
        let script = "Get-NetConnectionProfile | Where-Object { $_.NetworkCategory -eq 'Public' } | ForEach-Object { $_.Name }";
        match powershell(script) {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect(),
            _ => Vec::new(),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn rule_ok(_port: u16, _internet: bool) -> bool {
        true
    }
    pub fn install(_port: u16, _internet: bool) -> Result<(), String> {
        Err("firewall setup is only needed on Windows".into())
    }
    pub fn request_install(_port: u16, _internet: bool) -> Result<(), String> {
        Ok(())
    }
    pub fn public_networks() -> Vec<String> {
        Vec::new()
    }
}

pub use imp::install;

/// Called on normal startup. Never fatal: reports what to do through `log` if something is off.
pub fn ensure(port: u16, internet: bool, log: &dyn Fn(String)) {
    if !imp::rule_ok(port, internet) {
        log("updating the firewall rule: click Yes on the Windows prompt".into());
        match imp::request_install(port, internet) {
            Ok(()) if imp::rule_ok(port, internet) => log(if internet {
                "firewall rule set (this program only, Private networks; open to the internet through the router port)".into()
            } else {
                "firewall rule set (this program only, Private networks, home network and Tailscale only)".into()
            }),
            Ok(()) => log("warning: firewall rule could not be confirmed; if the phone cannot connect, restart Remote Play".into()),
            Err(e) => log(format!("warning: firewall rule not added ({e}); the phone may not be able to connect. Restart Remote Play to try again")),
        }
    }
    for name in imp::public_networks() {
        log(format!(
            "warning: Windows treats network '{name}' as Public, so the phone cannot connect over it. \
             Fix: Settings > Network & internet > Wi-Fi > {name} > Network profile type > Private"
        ));
    }
}

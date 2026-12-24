//! Linux: make sure the logged-in user can open the LCD's hidraw node.
//! The installer drops a udev rule; the AppImage cannot, so the app offers to install the
//! same rule itself through pkexec (graphical password prompt, once).

// NoPanel and Denied are only produced by the Linux check
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// no Thermaltake LCD connected
    NoPanel,
    Ok,
    /// panel present but /dev/hidrawN is not readable+writable by this user
    Denied(String),
}

pub const RULE: &str = include_str!("../packaging/linux/70-ttlcd.rules");
pub const RULE_PATH: &str = "/etc/udev/rules.d/70-ttlcd.rules";

#[cfg(target_os = "linux")]
pub fn status() -> Access {
    use std::ffi::CString;
    let Ok(rd) = std::fs::read_dir("/sys/class/hidraw") else { return Access::NoPanel };
    let mut found = None;
    for e in rd.flatten() {
        let ue = std::fs::read_to_string(e.path().join("device/uevent")).unwrap_or_default();
        if ue.lines().any(|l| l.to_ascii_uppercase().starts_with("HID_ID=0003:0000264A:")) {
            let node = format!("/dev/{}", e.file_name().to_string_lossy());
            let ok = CString::new(node.clone()).map(|c| unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) == 0 }).unwrap_or(false);
            if ok {
                return Access::Ok;
            }
            found = Some(node);
        }
    }
    match found {
        Some(n) => Access::Denied(n),
        None => Access::NoPanel,
    }
}

#[cfg(not(target_os = "linux"))]
pub fn status() -> Access {
    Access::Ok
}

/// Shell commands that install the rule (shown to the user as a manual alternative too).
pub fn manual_commands() -> String {
    format!(
        "sudo tee {RULE_PATH} > /dev/null <<'EOF'\n{}EOF\nsudo rm -f /etc/udev/rules.d/99-ttlcd.rules\nsudo udevadm control --reload-rules\nsudo udevadm trigger --action=change --subsystem-match=hidraw",
        RULE
    )
}

/// Install the udev rule with pkexec and re-apply permissions to connected devices.
#[cfg(target_os = "linux")]
pub fn grant() -> Result<(), String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let tmp = dir.join(format!("ttlcd-udev-{}.rules", std::process::id()));
    std::fs::write(&tmp, RULE).map_err(|e| e.to_string())?;
    let script = format!(
        "install -m 644 '{}' {RULE_PATH} && rm -f /etc/udev/rules.d/99-ttlcd.rules && udevadm control --reload-rules && udevadm trigger --action=change --subsystem-match=hidraw && udevadm settle",
        tmp.display()
    );
    let out = std::process::Command::new("pkexec").args(["/bin/sh", "-c", &script]).output();
    let _ = std::fs::remove_file(&tmp);
    match out {
        Err(e) => Err(format!("pkexec: {e}")),
        Ok(o) if o.status.success() => Ok(()),
        // 126 = dismissed / not authorized, 127 = no polkit agent
        Ok(o) => Err(match o.status.code() {
            Some(126) => crate::i18n::t("password prompt cancelled or not authorized").to_string(),
            Some(127) => crate::i18n::t("no password agent (polkit) is running; use the commands below in a terminal").to_string(),
            c => format!("pkexec exit {:?}: {}", c, String::from_utf8_lossy(&o.stderr).trim()),
        }),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn grant() -> Result<(), String> {
    Ok(())
}

use std::path::Path;
use tokio::process::Command;

pub fn detect_pkg_manager() -> &'static str {
    if Path::new("/usr/bin/pacman").exists() {
        "pacman"
    } else if Path::new("/usr/bin/apt-get").exists() {
        "apt"
    } else if Path::new("/usr/bin/dnf").exists() {
        "dnf"
    } else if Path::new("/usr/bin/zypper").exists() {
        "zypper"
    } else {
        "unknown"
    }
}

pub fn check_reboot_required() -> bool {
    Path::new("/var/run/reboot-required").exists()
        || Path::new("/run/reboot-required").exists()
}

pub async fn check_updates() -> serde_json::Value {
    let mgr = detect_pkg_manager();
    let mut packages: Vec<serde_json::Value> = Vec::new();

    match mgr {
        "apt" => {
            if let Ok(out) = Command::new("apt-get")
                .args(["-s", "dist-upgrade"])
                .output()
                .await
            {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    for line in stdout.lines().filter(|l| l.starts_with("Inst ")).take(50) {
                        let name = line.split_whitespace().nth(1).unwrap_or_default();
                        if !name.is_empty() {
                            packages.push(serde_json::json!({ "name": name, "raw": line }));
                        }
                    }
                }
            }
        }
        "pacman" => {
            if let Ok(out) = Command::new("pacman").args(["-Qu"]).output().await {
                let stdout = String::from_utf8_lossy(&out.stdout);
                for line in stdout.lines().filter(|l| !l.trim().is_empty()).take(80) {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    let name = parts.first().copied().unwrap_or_default();
                    let new_v = parts.last().copied().unwrap_or_default();
                    packages.push(serde_json::json!({
                        "name": name,
                        "old_version": parts.get(1).copied().unwrap_or_default(),
                        "new_version": new_v,
                    }));
                }
            }
        }
        _ => {}
    }

    serde_json::json!({
        "pkg_manager": mgr,
        "pending_count": packages.len(),
        "packages": packages,
        "reboot_required": check_reboot_required(),
        "last_checked": chrono::Local::now().format("%d/%m/%Y %H:%M:%S").to_string(),
    })
}

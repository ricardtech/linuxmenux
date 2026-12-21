use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};
use serde::Serialize;
use sysinfo::{Disks, Networks, System};

#[derive(Debug, Clone, Serialize)]
pub struct CpuMetrics {
    pub cores: usize,
    pub usage_percent: f32,
    pub load_1m: f64,
    pub load_5m: f64,
    pub load_15m: f64,
    pub load_percent: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryMetrics {
    pub ram_total: u64,
    pub ram_used: u64,
    pub ram_available: u64,
    pub ram_percent: f64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub swap_percent: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiskMount {
    pub device: String,
    #[serde(rename = "type")]
    pub fs_type: String,
    pub mountpoint: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub usage_percent: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProcessEntry {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub status: String,
}

pub struct MetricsService {
    sys: Mutex<System>,
    db: Mutex<Connection>,
}

impl MetricsService {
    pub fn new(data_dir: &Path) -> rusqlite::Result<Self> {
        let _ = std::fs::create_dir_all(data_dir);
        let db_path = data_dir.join("metrics_history.db");
        let conn = Connection::open(db_path)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS metrics_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp INTEGER NOT NULL,
                cpu_percent REAL NOT NULL,
                ram_percent REAL NOT NULL,
                load_1m REAL NOT NULL,
                net_rx_bytes INTEGER DEFAULT 0,
                net_tx_bytes INTEGER DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_metrics_ts ON metrics_history(timestamp);
            ",
        )?;

        let mut sys = System::new_all();
        sys.refresh_all();

        Ok(Self {
            sys: Mutex::new(sys),
            db: Mutex::new(conn),
        })
    }

    pub fn collect_snapshot(&self) -> serde_json::Value {
        let mut sys = self.sys.lock().expect("sys mutex");
        sys.refresh_cpu_usage();
        sys.refresh_memory();

        let cores = sys.cpus().len().max(1);
        let cpu_usage = sys.global_cpu_usage();
        let load = System::load_average();
        let load_pct = ((load.one / cores as f64) * 1000.0).round() / 10.0;

        let ram_total = sys.total_memory();
        let ram_avail = sys.available_memory();
        let ram_used = ram_total.saturating_sub(ram_avail);
        let ram_pct = if ram_total > 0 {
            ((ram_used as f64 / ram_total as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };

        let swap_total = sys.total_swap();
        let swap_used = sys.used_swap();
        let swap_pct = if swap_total > 0 {
            ((swap_used as f64 / swap_total as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };

        let disks = get_disk_mounts();
        let uptime = System::uptime();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();

        serde_json::json!({
            "cpu": CpuMetrics {
                cores,
                usage_percent: (cpu_usage * 10.0).round() / 10.0,
                load_1m: (load.one * 100.0).round() / 100.0,
                load_5m: (load.five * 100.0).round() / 100.0,
                load_15m: (load.fifteen * 100.0).round() / 100.0,
                load_percent: load_pct,
            },
            "memory": MemoryMetrics {
                ram_total,
                ram_used,
                ram_available: ram_avail,
                ram_percent: ram_pct,
                swap_total,
                swap_used,
                swap_percent: swap_pct,
            },
            "disks": disks,
            "uptime_seconds": uptime,
            "timestamp": now,
        })
    }

    pub fn record_sample(&self) {
        let mut sys = self.sys.lock().expect("sys mutex");
        sys.refresh_cpu_usage();
        sys.refresh_memory();

        let cpu_pct = sys.global_cpu_usage() as f64;
        let ram_total = sys.total_memory();
        let ram_avail = sys.available_memory();
        let ram_pct = if ram_total > 0 {
            (ram_total.saturating_sub(ram_avail) as f64 / ram_total as f64) * 100.0
        } else {
            0.0
        };
        let load_1m = System::load_average().one;
        drop(sys);

        let networks = Networks::new_with_refreshed_list();
        let (mut rx, mut tx) = (0i64, 0i64);
        for (_name, data) in &networks {
            rx += data.total_received() as i64;
            tx += data.total_transmitted() as i64;
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;

        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "INSERT INTO metrics_history (timestamp, cpu_percent, ram_percent, load_1m, net_rx_bytes, net_tx_bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![ts, cpu_pct, ram_pct, load_1m, rx, tx],
            );
            let cutoff = ts - (7 * 86400);
            let _ = conn.execute(
                "DELETE FROM metrics_history WHERE timestamp < ?1",
                params![cutoff],
            );
        }
    }

    pub fn query_history(&self, hours: i64) -> Vec<serde_json::Value> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let since = now - (hours.max(1) * 3600);

        let Ok(conn) = self.db.lock() else {
            return Vec::new();
        };
        let mut stmt = match conn.prepare(
            "SELECT timestamp, cpu_percent, ram_percent, load_1m, net_rx_bytes, net_tx_bytes
             FROM metrics_history WHERE timestamp >= ?1 ORDER BY timestamp ASC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };

        let rows = match stmt.query_map(params![since], |r| {
            Ok(serde_json::json!({
                "timestamp": r.get::<_, i64>(0)?,
                "cpu": r.get::<_, f64>(1)?,
                "ram": r.get::<_, f64>(2)?,
                "load": r.get::<_, f64>(3)?,
                "net_rx": r.get::<_, i64>(4)?,
                "net_tx": r.get::<_, i64>(5)?,
            }))
        }) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };

        rows.filter_map(Result::ok).collect()
    }

    pub fn top_processes(&self, limit: usize) -> Vec<ProcessEntry> {
        let mut sys = self.sys.lock().expect("sys mutex");
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        let mut list: Vec<ProcessEntry> = sys
            .processes()
            .iter()
            .map(|(pid, proc_)| ProcessEntry {
                pid: pid.as_u32(),
                name: proc_.name().to_string_lossy().to_string(),
                cpu_percent: (proc_.cpu_usage() * 10.0).round() / 10.0,
                memory_bytes: proc_.memory(),
                status: format!("{:?}", proc_.status()),
            })
            .collect();
        list.sort_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        list.truncate(limit);
        list
    }

    pub fn system_info(&self) -> serde_json::Value {
        let hostname = System::host_name().unwrap_or_else(|| "linux".to_string());
        let os_name = System::long_os_version().unwrap_or_else(|| "Linux".to_string());
        let kernel = System::kernel_version().unwrap_or_default();
        let arch = std::env::consts::ARCH;

        serde_json::json!({
            "hostname": hostname,
            "os": os_name,
            "kernel": kernel,
            "arch": arch,
            "uptime_seconds": System::uptime(),
        })
    }
}

pub fn get_disk_mounts() -> Vec<DiskMount> {
    let disks = Disks::new_with_refreshed_list();
    let mut mounts = Vec::new();
    for d in &disks {
        let fs_type = d.file_system().to_string_lossy().to_string();
        let dev = d.name().to_string_lossy().to_string();
        if dev.starts_with("/dev/") || matches!(fs_type.as_str(), "zfs" | "btrfs" | "ext4" | "xfs") {
            let total = d.total_space();
            let avail = d.available_space();
            let used = total.saturating_sub(avail);
            let pct = if total > 0 {
                ((used as f64 / total as f64) * 100.0).round() as u64
            } else {
                0
            };
            mounts.push(DiskMount {
                device: dev,
                fs_type,
                mountpoint: d.mount_point().to_string_lossy().to_string(),
                total_bytes: total,
                used_bytes: used,
                available_bytes: avail,
                usage_percent: pct.to_string(),
            });
        }
    }
    mounts
}

use std::path::PathBuf;

#[derive(Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub static_dir: PathBuf,
    pub app_version: String,
}

impl AppConfig {
    pub fn load() -> Self {
        let host = std::env::var("HOST")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "0.0.0.0".to_string());

        let port = std::env::var("PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8008);

        let data_dir = resolve_data_dir();
        let static_dir = resolve_static_dir();

        Self {
            host,
            port,
            data_dir,
            static_dir,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

fn resolve_data_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("LINUXMENUX_DATA_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
    }

    let system_dir = PathBuf::from("/var/lib/linuxmenux");
    if system_dir.is_dir() && std::fs::OpenOptions::new().write(true).open(system_dir.join(".perm_check")).is_ok() {
        let _ = std::fs::remove_file(system_dir.join(".perm_check"));
        return system_dir;
    }

    let local_dir = PathBuf::from("./backend/data");
    if local_dir.is_dir() {
        return local_dir;
    }

    let fallback = PathBuf::from("./data");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

fn resolve_static_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("LINUXMENUX_STATIC_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    for candidate in [
        "./backend/static",
        "/usr/local/share/linuxmenux/backend/static",
        "./static",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_dir() {
            return p;
        }
    }

    PathBuf::from("./backend/static")
}

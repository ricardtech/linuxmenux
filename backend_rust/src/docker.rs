use tokio::process::Command;

async fn run_cmd(bin: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(bin).args(args).output().await.ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        None
    }
}

pub async fn list_containers_json() -> serde_json::Value {
    let Some(raw) = run_cmd("docker", &["ps", "-a", "--format", "{{json .}}"]).await else {
        return serde_json::json!([]);
    };
    let items: Vec<serde_json::Value> = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l.trim()).ok())
        .collect();
    serde_json::Value::Array(items)
}

pub async fn list_swarm_services_json() -> serde_json::Value {
    let Some(raw) = run_cmd("docker", &["service", "ls", "--format", "{{json .}}"]).await else {
        return serde_json::json!([]);
    };
    let items: Vec<serde_json::Value> = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l.trim()).ok())
        .collect();
    serde_json::Value::Array(items)
}

pub async fn docker_overview() -> serde_json::Value {
    let (containers, services) = tokio::join!(list_containers_json(), list_swarm_services_json());
    let container_count = containers.as_array().map(|a| a.len()).unwrap_or(0);
    let service_count = services.as_array().map(|a| a.len()).unwrap_or(0);
    serde_json::json!({
        "available": run_cmd("docker", &["info", "--format", "{{.ServerVersion}}"]).await.is_some(),
        "containers_count": container_count,
        "services_count": service_count,
        "containers": containers,
        "services": services,
    })
}

pub async fn container_action(container_id: &str, action: &str) -> Result<String, String> {
    let allowed = matches!(action, "start" | "stop" | "restart" | "pause" | "unpause");
    if !allowed {
        return Err(format!("Ação não permitida: {action}"));
    }
    let clean_id: String = container_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .collect();
    if clean_id.is_empty() {
        return Err("ID de container inválido".to_string());
    }

    let out = Command::new("docker")
        .args([action, &clean_id])
        .output()
        .await
        .map_err(|e| format!("Falha ao executar docker {action}: {e}"))?;

    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub async fn container_logs(container_id: &str, tail: usize) -> String {
    let clean_id: String = container_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .collect();
    if clean_id.is_empty() {
        return String::new();
    }
    let tail_arg = tail.clamp(10, 2000).to_string();
    let out = Command::new("docker")
        .args(["logs", "--tail", &tail_arg, &clean_id])
        .output()
        .await;
    match out {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).to_string();
            if s.is_empty() {
                s = String::from_utf8_lossy(&o.stderr).to_string();
            }
            s
        }
        Err(_) => String::new(),
    }
}

pub async fn inspect_firewall() -> serde_json::Value {
    let ufw = run_cmd("ufw", &["status", "numbered"]).await;
    let iptables = run_cmd("iptables", &["-L", "-n", "--line-numbers"]).await;
    let nft = run_cmd("nft", &["list", "ruleset"]).await;

    let engine = if ufw.as_deref().map(|s| s.contains("Status: active")).unwrap_or(false) {
        "ufw"
    } else if nft.is_some() {
        "nftables"
    } else if iptables.is_some() {
        "iptables"
    } else {
        "none"
    };

    serde_json::json!({
        "engine": engine,
        "active": engine != "none",
        "ufw_raw": ufw.unwrap_or_default(),
        "iptables_raw": iptables.unwrap_or_default(),
    })
}

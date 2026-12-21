mod auth;
mod config;
mod docker;
mod metrics;
mod terminal;
mod updates;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, StatusCode};
use axum::middleware;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

use crate::auth::{
    generate_jwt, generate_totp_secret, hash_password, load_auth_config, save_auth_config,
    security_and_auth_middleware, verify_password, verify_totp_code, AuthConfig,
};
use crate::config::AppConfig;
use crate::metrics::MetricsService;
use crate::terminal::{issue_terminal_ticket, ws_terminal_handler, TicketStore};

#[derive(Clone)]
pub struct AppState {
    pub config: AppConfig,
    pub metrics: Arc<MetricsService>,
    pub terminal_tickets: Arc<TicketStore>,
    pub http_client: reqwest::Client,
}

async fn health_handler() -> impl IntoResponse {
    Json(serde_json::json!({
        "status": "ok",
        "app": "Linux Menux",
        "runtime": "Rust (Axum)"
    }))
}

async fn platform_handler() -> impl IntoResponse {
    Json(serde_json::json!({
        "platform": "pve",
        "distro": updates::detect_pkg_manager(),
        "runtime": "Rust (Axum)"
    }))
}

async fn auth_status_handler(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = load_auth_config(&state.config.data_dir);
    Json(serde_json::json!({
        "configured": cfg.configured,
        "enabled": cfg.enabled,
        "username": if cfg.enabled { cfg.username } else { String::new() },
        "totp_enabled": cfg.totp_enabled,
        "telegram_2fa_enabled": cfg.telegram_2fa_enabled,
    }))
}

#[derive(Deserialize)]
struct AuthSetupBody {
    username: String,
    password: String,
}

async fn auth_setup_handler(
    State(state): State<AppState>,
    Json(body): Json<AuthSetupBody>,
) -> impl IntoResponse {
    if body.username.trim().is_empty() || body.password.len() < 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "detail": "Usuário e senha (mínimo 4 caracteres) são obrigatórios" })),
        );
    }

    let (password_hash, salt) = hash_password(&body.password);
    let mut cfg = load_auth_config(&state.config.data_dir);
    cfg.configured = true;
    cfg.enabled = true;
    cfg.username = body.username.trim().to_string();
    cfg.password_hash = password_hash;
    cfg.salt = salt;

    if let Err(err) = save_auth_config(&state.config.data_dir, &cfg) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "detail": format!("Erro ao salvar configuração: {err}") })),
        );
    }

    let token = generate_jwt(&state.config.data_dir, &cfg.username);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "token": token,
            "username": cfg.username,
        })),
    )
}

#[derive(Deserialize)]
struct AuthLoginBody {
    username: String,
    password: String,
    totp_code: Option<String>,
}

async fn auth_login_handler(
    State(state): State<AppState>,
    Json(body): Json<AuthLoginBody>,
) -> impl IntoResponse {
    let cfg = load_auth_config(&state.config.data_dir);
    if !cfg.enabled {
        let token = generate_jwt(&state.config.data_dir, "admin");
        return (
            StatusCode::OK,
            Json(serde_json::json!({ "success": true, "token": token, "username": "admin" })),
        );
    }

    if body.username.trim() != cfg.username
        || !verify_password(&body.password, &cfg.password_hash, &cfg.salt)
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "detail": "Usuário ou senha incorretos" })),
        );
    }

    if cfg.totp_enabled {
        let code = body.totp_code.as_deref().unwrap_or_default();
        if code.trim().is_empty() {
            return (
                StatusCode::OK,
                Json(serde_json::json!({
                    "requires_2fa": true,
                    "method": "totp"
                })),
            );
        }
        if !verify_totp_code(&cfg.totp_secret, code) {
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "detail": "Código TOTP inválido" })),
            );
        }
    }

    let token = generate_jwt(&state.config.data_dir, &cfg.username);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "token": token,
            "username": cfg.username
        })),
    )
}

async fn auth_decline_handler(State(state): State<AppState>) -> impl IntoResponse {
    let mut cfg: AuthConfig = load_auth_config(&state.config.data_dir);
    cfg.configured = true;
    cfg.enabled = false;
    let _ = save_auth_config(&state.config.data_dir, &cfg);
    Json(serde_json::json!({ "success": true }))
}

async fn totp_setup_handler(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = load_auth_config(&state.config.data_dir);
    let secret = generate_totp_secret();
    let user = if cfg.username.is_empty() {
        "admin"
    } else {
        &cfg.username
    };
    let uri = format!(
        "otpauth://totp/LinuxMenux:{user}?secret={secret}&issuer=LinuxMenux&algorithm=SHA1&digits=6&period=30"
    );
    Json(serde_json::json!({ "secret": secret, "otpauth_uri": uri }))
}

async fn system_info_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.metrics.system_info())
}

async fn hardware_live_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.metrics.collect_snapshot())
}

async fn storage_handler() -> impl IntoResponse {
    Json(serde_json::json!({ "mounts": metrics::get_disk_mounts() }))
}

#[derive(Deserialize)]
struct HistoryQuery {
    hours: Option<i64>,
}

async fn metrics_history_handler(
    State(state): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> impl IntoResponse {
    Json(state.metrics.query_history(q.hours.unwrap_or(24)))
}

async fn processes_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.metrics.top_processes(30))
}

async fn docker_overview_handler() -> impl IntoResponse {
    Json(docker::docker_overview().await)
}

async fn docker_containers_handler() -> impl IntoResponse {
    Json(docker::list_containers_json().await)
}

async fn docker_services_handler() -> impl IntoResponse {
    Json(docker::list_swarm_services_json().await)
}

#[derive(Deserialize)]
struct ContainerActionBody {
    action: String,
}

async fn docker_container_action_handler(
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ContainerActionBody>,
) -> impl IntoResponse {
    match docker::container_action(&id, &body.action).await {
        Ok(out) => (StatusCode::OK, Json(serde_json::json!({ "success": true, "output": out }))),
        Err(err) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "detail": err }))),
    }
}

#[derive(Deserialize)]
struct LogsQuery {
    tail: Option<usize>,
}

async fn docker_container_logs_handler(
    AxumPath(id): AxumPath<String>,
    Query(q): Query<LogsQuery>,
) -> impl IntoResponse {
    let logs = docker::container_logs(&id, q.tail.unwrap_or(200)).await;
    Json(serde_json::json!({ "logs": logs }))
}

async fn firewall_handler() -> impl IntoResponse {
    Json(docker::inspect_firewall().await)
}

async fn updates_check_handler() -> impl IntoResponse {
    Json(updates::check_updates().await)
}

async fn release_notes_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "version": state.config.app_version,
        "notes": "Backend migrado para Rust (Axum + portable-pty + sysinfo) com consumo < 12 MB de RAM."
    }))
}

async fn serve_spa_index(State(state): State<AppState>) -> Response {
    let index_path = state.config.static_dir.join("index.html");
    match tokio::fs::read_to_string(&index_path).await {
        Ok(html) => Html(html).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Frontend não encontrado em backend/static").into_response(),
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = AppConfig::load();
    let metrics = Arc::new(
        MetricsService::new(&config.data_dir).expect("Falha ao inicializar metrics_history.db"),
    );

    let metrics_bg = Arc::clone(&metrics);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        loop {
            ticker.tick().await;
            metrics_bg.record_sample();
        }
    });

    let http_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("Falha ao criar cliente HTTP");

    let state = AppState {
        config: config.clone(),
        metrics,
        terminal_tickets: Arc::new(TicketStore::default()),
        http_client,
    };

    let assets_dir = config.static_dir.join("assets");

    let app = Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/platform", get(platform_handler))
        .route("/api/auth/status", get(auth_status_handler))
        .route("/api/auth/setup", post(auth_setup_handler))
        .route("/api/auth/login", post(auth_login_handler))
        .route("/api/auth/decline", post(auth_decline_handler))
        .route("/api/auth/skip", post(auth_decline_handler))
        .route("/api/auth/2fa/totp/setup", post(totp_setup_handler))
        .route("/api/proxmenux/release-notes", get(release_notes_handler))
        .route("/api/system", get(system_info_handler))
        .route("/api/system-info", get(system_info_handler))
        .route("/api/hardware", get(hardware_live_handler))
        .route("/api/hardware/live", get(hardware_live_handler))
        .route("/api/health/full", get(hardware_live_handler))
        .route("/api/storage", get(storage_handler))
        .route("/api/storage/summary", get(storage_handler))
        .route("/api/metrics", get(metrics_history_handler))
        .route("/api/processes", get(processes_handler))
        .route("/api/docker/overview", get(docker_overview_handler))
        .route("/api/docker/containers", get(docker_containers_handler))
        .route("/api/docker/services", get(docker_services_handler))
        .route(
            "/api/docker/containers/{id}/action",
            post(docker_container_action_handler),
        )
        .route(
            "/api/docker/containers/{id}/logs",
            get(docker_container_logs_handler),
        )
        .route("/api/firewall", get(firewall_handler))
        .route("/api/security/firewall/status", get(firewall_handler))
        .route("/api/updates/check", get(updates_check_handler))
        .route("/api/terminal/ticket", post(issue_terminal_ticket))
        .route("/ws/terminal", get(ws_terminal_handler))
        .nest_service("/assets", ServeDir::new(assets_dir))
        .fallback(get(serve_spa_index))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_and_auth_middleware,
        ))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION]),
        )
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let addr = format!("{}:{}", config.host, config.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("Falha ao abrir porta TCP");

    tracing::info!("LinuxMenux (Rust Axum) rodando em http://{addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("Erro no servidor HTTP");
}

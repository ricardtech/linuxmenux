use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::AppState;

type HmacSha256 = Hmac<Sha256>;
type HmacSha1 = Hmac<Sha1>;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AuthConfig {
    #[serde(default)]
    pub configured: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password_hash: String,
    #[serde(default)]
    pub salt: String,
    #[serde(default)]
    pub totp_enabled: bool,
    #[serde(default)]
    pub totp_secret: String,
    #[serde(default)]
    pub telegram_2fa_enabled: bool,
    #[serde(default)]
    pub telegram_bot_token: String,
    #[serde(default)]
    pub telegram_chat_id: String,
    #[serde(default)]
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiTokenEntry {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    pub created_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct JwtClaims {
    sub: String,
    username: String,
    exp: u64,
    iat: u64,
    scope: String,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    ab.ct_eq(bb).into()
}

pub fn get_or_create_jwt_secret(data_dir: &Path) -> String {
    let _ = std::fs::create_dir_all(data_dir);
    let secret_path = data_dir.join("jwt_secret.key");
    if let Ok(content) = std::fs::read_to_string(&secret_path) {
        let trimmed = content.trim().to_string();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    let mut buf = [0u8; 32];
    rand::rng().fill_bytes(&mut buf);
    let key = hex::encode(buf);
    let _ = std::fs::write(&secret_path, &key);
    key
}

pub fn load_auth_config(data_dir: &Path) -> AuthConfig {
    let path = data_dir.join("auth.json");
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(cfg) = serde_json::from_str::<AuthConfig>(&raw) {
            return cfg;
        }
    }
    AuthConfig::default()
}

pub fn save_auth_config(data_dir: &Path, cfg: &AuthConfig) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("auth.json");
    let json = serde_json::to_string_pretty(cfg)?;
    std::fs::write(path, json)
}

pub fn hash_password(password: &str) -> (String, String) {
    let mut salt_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = hex::encode(salt_bytes);
    let mut dk = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), 200_000, &mut dk);
    (format!("pbkdf2_sha256${}", hex::encode(dk)), salt)
}

pub fn verify_password(password: &str, hashed: &str, salt: &str) -> bool {
    if hashed.is_empty() || salt.is_empty() {
        return false;
    }
    if let Some(expected) = hashed.strip_prefix("pbkdf2_sha256$") {
        let mut dk = [0u8; 32];
        pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), 200_000, &mut dk);
        return constant_time_eq(&hex::encode(dk), expected);
    }
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(password.as_bytes());
    let calc = hex::encode(hasher.finalize());
    constant_time_eq(&calc, hashed)
}

pub fn generate_jwt(data_dir: &Path, username: &str) -> String {
    let key = get_or_create_jwt_secret(data_dir);
    let now = now_secs();
    let header_b64 = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let claims = JwtClaims {
        sub: username.to_string(),
        username: username.to_string(),
        exp: now + (86400 * 30),
        iat: now,
        scope: "admin".to_string(),
    };
    let payload_json = serde_json::to_vec(&claims).unwrap_or_default();
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json);
    let signing_input = format!("{header_b64}.{payload_b64}");

    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("valid HMAC key");
    mac.update(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{signing_input}.{sig_b64}")
}

pub fn verify_jwt(data_dir: &Path, token: &str) -> Option<String> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let key = get_or_create_jwt_secret(data_dir);
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).ok()?;
    mac.update(signing_input.as_bytes());
    let expected_sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    if !constant_time_eq(&expected_sig, parts[2]) {
        return None;
    }
    let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1]).ok()?;
    let claims: JwtClaims = serde_json::from_slice(&payload_bytes).ok()?;
    if claims.exp < now_secs() {
        return None;
    }
    Some(claims.username)
}

pub fn verify_api_token(data_dir: &Path, raw_token: &str) -> Option<String> {
    if !raw_token.starts_with("lmx_") {
        return None;
    }
    let raw = std::fs::read_to_string(data_dir.join("api_tokens.json")).ok()?;
    let entries: Vec<ApiTokenEntry> = serde_json::from_str(&raw).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(raw_token.as_bytes());
    let token_hash = hex::encode(hasher.finalize());
    for entry in entries {
        if constant_time_eq(&entry.token_hash, &token_hash) {
            return Some(entry.name);
        }
    }
    None
}

pub fn generate_totp_secret() -> String {
    let mut raw = [0u8; 20];
    rand::rng().fill_bytes(&mut raw);
    BASE32_NOPAD.encode(&raw).chars().take(16).collect()
}

fn totp_at(secret: &str, counter: u64) -> Option<String> {
    let clean = secret.trim().to_uppercase();
    let key = BASE32_NOPAD.decode(clean.as_bytes()).ok()?;
    let mut mac = HmacSha1::new_from_slice(&key).ok()?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[19] & 0x0f) as usize;
    let code_int = (((digest[offset] & 0x7f) as u32) << 24
        | (digest[offset + 1] as u32) << 16
        | (digest[offset + 2] as u32) << 8
        | (digest[offset + 3] as u32))
        % 1_000_000;
    Some(format!("{code_int:06}"))
}

pub fn verify_totp_code(secret: &str, code: &str) -> bool {
    let clean: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if clean.len() != 6 || secret.is_empty() {
        return false;
    }
    let step = now_secs() / 30;
    for offset in [-1i64, 0, 1] {
        let counter = (step as i64 + offset).max(0) as u64;
        if let Some(expected) = totp_at(secret, counter) {
            if constant_time_eq(&expected, &clean) {
                return true;
            }
        }
    }
    false
}

pub async fn send_telegram_2fa_code(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    code: &str,
) -> Result<(), String> {
    let tok = bot_token.trim();
    let cid = chat_id.trim();
    if tok.is_empty() || cid.is_empty() {
        return Err("Bot Token e Chat ID do Telegram são obrigatórios.".to_string());
    }
    let url = format!("https://api.telegram.org/bot{tok}/sendMessage");
    let body = serde_json::json!({
        "chat_id": cid,
        "text": format!("🔐 *Linux Menux - Monitor*\nSeu código de verificação 2FA é: `{code}`\n\nVálido por 5 minutos."),
        "parse_mode": "Markdown"
    });
    let res = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Erro ao enviar no Telegram: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("Falha HTTP {} na API do Telegram.", res.status()));
    }
    Ok(())
}

pub async fn security_and_auth_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let public_paths = [
        "/api/health",
        "/api/platform",
        "/api/auth/status",
        "/api/auth/setup",
        "/api/auth/login",
        "/api/auth/decline",
        "/api/auth/skip",
        "/api/auth/2fa/resend",
    ];

    if path.starts_with("/api/")
        && !public_paths.contains(&path.as_str())
        && req.method() != Method::OPTIONS
    {
        let cfg = load_auth_config(&state.config.data_dir);
        if cfg.enabled {
            let mut token = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .map(str::trim)
                .unwrap_or_default()
                .to_string();

            if token.is_empty() {
                if let Some(cookie_hdr) = req.headers().get(header::COOKIE).and_then(|v| v.to_str().ok()) {
                    for part in cookie_hdr.split(';') {
                        if let Some(val) = part.trim().strip_prefix("lmx_token=") {
                            token = val.trim().to_string();
                            break;
                        }
                    }
                }
            }

            let valid = verify_jwt(&state.config.data_dir, &token).is_some()
                || verify_api_token(&state.config.data_dir, &token).is_some();

            if !valid {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({ "detail": "Não autorizado" })),
                )
                    .into_response();
            }
        }
    }

    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        header::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::HeaderName::from_static("x-frame-options"),
        header::HeaderValue::from_static("SAMEORIGIN"),
    );
    headers.insert(
        header::HeaderName::from_static("referrer-policy"),
        header::HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_password_roundtrip() {
        let (hash, salt) = hash_password("RicardTech2026!");
        assert!(hash.starts_with("pbkdf2_sha256$"));
        assert!(verify_password("RicardTech2026!", &hash, &salt));
        assert!(!verify_password("wrong", &hash, &salt));
    }
}

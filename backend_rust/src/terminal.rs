use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use rand::Rng;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::AppState;

const TICKET_TTL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct TicketStore {
    tickets: Mutex<HashMap<String, Instant>>,
}

impl TicketStore {
    pub fn issue(&self) -> String {
        let mut guard = self.tickets.lock().expect("ticket mutex");
        let now = Instant::now();
        guard.retain(|_, ts| now.duration_since(*ts) <= TICKET_TTL);

        let mut raw = [0u8; 24];
        rand::rng().fill_bytes(&mut raw);
        let ticket = hex::encode(raw);
        guard.insert(ticket.clone(), now);
        ticket
    }

    pub fn consume(&self, ticket: &str) -> bool {
        if ticket.trim().is_empty() {
            return false;
        }
        let mut guard = self.tickets.lock().expect("ticket mutex");
        match guard.remove(ticket) {
            Some(ts) => Instant::now().duration_since(ts) <= TICKET_TTL,
            None => false,
        }
    }
}

pub async fn issue_terminal_ticket(State(state): State<AppState>) -> impl IntoResponse {
    let ticket = state.terminal_tickets.issue();
    Json(serde_json::json!({ "ticket": ticket, "ttl": 5 }))
}

#[derive(Deserialize)]
pub struct WsTerminalQuery {
    pub ticket: Option<String>,
}

pub async fn ws_terminal_handler(
    State(state): State<AppState>,
    Query(q): Query<WsTerminalQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let ticket = q.ticket.unwrap_or_default();
    if !state.terminal_tickets.consume(&ticket) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "detail": "Ticket de terminal inválido ou expirado" })),
        )
            .into_response();
    }

    ws.on_upgrade(handle_terminal_socket)
}

async fn handle_terminal_socket(mut socket: WebSocket) {
    let pty_system = native_pty_system();
    let pair = match pty_system.openpty(PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    }) {
        Ok(p) => p,
        Err(err) => {
            let _ = socket
                .send(Message::Text(format!("\r\nErro ao abrir PTY: {err}\r\n").into()))
                .await;
            return;
        }
    };

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
    let mut cmd = CommandBuilder::new(shell);
    cmd.env("TERM", "xterm-256color");
    if let Ok(home) = std::env::var("HOME") {
        cmd.cwd(home);
    }

    let mut child = match pair.slave.spawn_command(cmd) {
        Ok(c) => c,
        Err(err) => {
            let _ = socket
                .send(Message::Text(format!("\r\nErro ao iniciar shell: {err}\r\n").into()))
                .await;
            return;
        }
    };
    drop(pair.slave);

    let master = Arc::new(Mutex::new(pair.master));
    let reader_res = { master.lock().unwrap().try_clone_reader() };
    let mut reader = match reader_res {
        Ok(r) => r,
        Err(err) => {
            let _ = socket
                .send(Message::Text(format!("\r\nErro ao ler PTY: {err}\r\n").into()))
                .await;
            let _ = child.kill();
            return;
        }
    };
    let writer_res = { master.lock().unwrap().take_writer() };
    let mut writer = match writer_res {
        Ok(w) => w,
        Err(err) => {
            let _ = socket
                .send(Message::Text(format!("\r\nErro ao escrever PTY: {err}\r\n").into()))
                .await;
            let _ = child.kill();
            return;
        }
    };

    let (tx_out, mut rx_out) = mpsc::channel::<String>(128);

    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    if tx_out.blocking_send(text).is_err() {
                        break;
                    }
                }
            }
        }
    });

    loop {
        tokio::select! {
            Some(chunk) = rx_out.recv() => {
                if socket.send(Message::Text(chunk.into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(txt))) => {
                        let s = txt.as_str();
                        if s.contains("\"resize\"") {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(s) {
                                let rows = val.get("rows").and_then(|v| v.as_u64()).unwrap_or(24) as u16;
                                let cols = val.get("cols").and_then(|v| v.as_u64()).unwrap_or(80) as u16;
                                if let Ok(m) = master.lock() {
                                    let _ = m.resize(PtySize {
                                        rows: rows.max(1),
                                        cols: cols.max(1),
                                        pixel_width: 0,
                                        pixel_height: 0,
                                    });
                                }
                            }
                        } else if s == "{\"type\":\"ping\"}" || s == "{\"type\": \"ping\"}" {
                            if socket.send(Message::Text("{\"type\":\"pong\"}".into())).await.is_err() {
                                break;
                            }
                        } else if writer.write_all(s.as_bytes()).is_err() {
                            break;
                        } else {
                            let _ = writer.flush();
                        }
                    }
                    Some(Ok(Message::Binary(bin))) => {
                        if writer.write_all(&bin).is_err() {
                            break;
                        }
                        let _ = writer.flush();
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_is_single_use() {
        let store = TicketStore::default();
        let t = store.issue();
        assert!(store.consume(&t));
        assert!(!store.consume(&t));
    }
}

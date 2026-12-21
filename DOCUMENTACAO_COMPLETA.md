# 📘 Documentação Oficial Completa — LinuxMenux (Ecossistema Ricard Tech)

> **Versão Documentada**: **`v1.6.0`**  
> **Stack Principal**: Backend Nativo **Rust** (`backend_rust/`: Axum 0.8 + Tokio + `portable-pty` 0.9 + `sysinfo` 0.33 + SQLite `rusqlite` 0.44) + Frontend **Vue 3** (`frontend/`, Vite, Chart.js, `xterm`, `lucide-vue-next`) + Backend Legado Python (`backend/`) + Systemd (`systemd/`)  
> **Última Atualização**: 21/12/2026

---

## 1. Arquitetura Geral & Estrutura de Diretórios

- `backend_rust/`: Novo servidor nativo em **Rust** (meta `< 12 MB RAM`, binário único sem dependência de Python/`venv`):
  - `src/config.rs`: Resolução de `HOST`/`PORT` (padrão `0.0.0.0:8008`), diretório persistente (`LINUXMENUX_DATA_DIR`, `/var/lib/linuxmenux` ou `./backend/data`) e assets estáticos (`./backend/static`).
  - `src/auth.rs`: Compatibilidade integral com `auth.json`, `jwt_secret.key`, `api_tokens.json` (`lmx_*`), hash `PBKDF2-HMAC-SHA256` (200.000 iterações), JWT `HS256`, TOTP `SHA1` (Base32, 6 dígitos) e middleware `security_and_auth_middleware`.
  - `src/terminal.rs`: Emissão de tickets de uso único com TTL de 5s (`TicketStore`) e bridge WebSocket ↔ PTY real via `portable-pty` (`resize`, `ping`/`pong`).
  - `src/metrics.rs`: Coleta nativa de CPU, Load Average, RAM, Swap, discos e top 30 processos via `sysinfo`, com gravação periódica (60s) em `metrics_history.db` (SQLite WAL, retenção 7 dias).
  - `src/docker.rs`: Listagem de containers/serviços Swarm, logs, ações seguras (`start`, `stop`, `restart`, `pause`, `unpause`) e inspeção de firewall (`ufw`, `nftables`, `iptables`).
  - `src/updates.rs`: Detecção de gerenciador de pacotes (`pacman`, `apt`, `dnf`, `zypper`), pendências de atualização e marcador `/var/run/reboot-required`.
  - `src/main.rs`: Roteador Axum, SPA fallback (`backend/static/index.html`) e *graceful shutdown* (`SIGINT`/`SIGTERM`).
- `backend/`: API e automações legadas em Python/FastAPI mantidas intactas para convivência segura até o cutover.
- `frontend/`: Interface web em Vue 3 + Vite (`src/App.vue`, `src/components/`, `src/lib/`).
- `scripts/` & `systemd/`: Scripts de instalação/remoção e units systemd.

---

## 2. Endpoints Principais (`backend_rust/`)

- **Saúde & Plataforma:** `GET /api/health`, `GET /api/platform`, `GET /api/proxmenux/release-notes`
- **Autenticação & 2FA:** `GET /api/auth/status`, `POST /api/auth/setup`, `POST /api/auth/login`, `POST /api/auth/decline`, `POST /api/auth/skip`, `POST /api/auth/2fa/totp/setup`
- **Sistema & Métricas:** `GET /api/system`, `GET /api/system-info`, `GET /api/hardware`, `GET /api/hardware/live`, `GET /api/health/full`, `GET /api/storage`, `GET /api/storage/summary`, `GET /api/metrics?hours=24`, `GET /api/processes`
- **Docker & Firewall:** `GET /api/docker/overview`, `GET /api/docker/containers`, `GET /api/docker/services`, `POST /api/docker/containers/{id}/action`, `GET /api/docker/containers/{id}/logs`, `GET /api/firewall`, `GET /api/security/firewall/status`
- **Atualizações & Terminal:** `GET /api/updates/check`, `POST /api/terminal/ticket`, `WS /ws/terminal?ticket=...`

---

## 3. Sistema PWA & Identidade Visual (`v1.5.3`)
- `frontend/index.html` e `frontend/src/main.js` configurados com `<link rel="manifest">`, ícones `192x192`/`512x512` e registro de `/sw.js`.

---

## 4. Build, Testes & Métricas
- **Build Frontend**: `cd frontend && bun install && bun ./node_modules/vite/bin/vite.js build`
- **Testes Rust (no SRV01BR `/tmp`)**: `docker run --rm -v /tmp/linuxmenux_rust_build:/app -w /app rust:1-bookworm cargo test` (`2 passed; 0 failed`)
- **Métricas de Código**: **20.244 linhas** de código em **69 arquivos-fonte** (`33` `.vue` · `15` `.py` · `8` `.js` · `7` `.rs` · `3` `.sh` · `1` `.service` · `1` `.html` · `1` `.css`).

pub mod agent;
pub mod config;
pub mod db;
pub mod error;
pub mod mcp;
pub mod models;
pub mod routes;
pub mod services;
pub mod utils;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderValue, Method, Request, StatusCode},
    middleware,
    response::{IntoResponse, Json, Response},
    routing::{any, get},
    Router,
};
use serde_json::json;
use tokio::net::TcpListener;
use tower_http::services::{ServeDir, ServeFile};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::db::Database;
use crate::services::agent_service::AgentService;
use crate::services::git_service::GitService;
use crate::utils::{DataEventEmitter, SSEEmitter};

// Re-export Args from the binary crate via a local struct
// (main.rs defines the actual CLI args, lib.rs accepts them)

/// Arguments passed from the binary entry point.
pub struct RunArgs {
    pub port: Option<u16>,
    pub database_path: Option<String>,
    pub no_open: bool,
}

/// Shared application state passed to all handlers.
#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub config: Arc<Config>,
    pub auth_token: Option<String>,
    pub startup_id: String,
    pub sse_emitter: Arc<SSEEmitter>,
    pub data_emitter: Arc<DataEventEmitter>,
    pub agent_service: Arc<AgentService>,
    pub git_service: Arc<GitService>,
}

/// Initializes logging with tracing-subscriber.
fn init_logging(log_level: &str) {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(log_level));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();
}

/// Generates a random startup authentication token.
fn generate_startup_token() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let bytes: [u8; 32] = rng.gen();
    hex::encode(bytes)
}

/// Returns the first non-internal IPv4 address (LAN IP).
fn get_lan_ip() -> String {
    use std::net::UdpSocket;
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = socket.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "localhost".to_string()
}

/// Opens the default browser with the given URL.
fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", url])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Checks if an origin is allowed for CORS (localhost + RFC 1918 private IPs).
fn is_allowed_origin(origin: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };

    if host == "localhost" || host == "127.0.0.1" || host == "[::1]" {
        return true;
    }

    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let octets = ip.octets();
        if octets[0] == 10 {
            return true;
        }
        if octets[0] == 172 && (16..=31).contains(&octets[1]) {
            return true;
        }
        if octets[0] == 192 && octets[1] == 168 {
            return true;
        }
    }

    false
}

/// Auth middleware — checks Bearer token or ?token= query param.
async fn auth_middleware(
    State(state): State<AppState>,
    req: Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let Some(ref expected_token) = state.auth_token else {
        return next.run(req).await;
    };

    // Loopback bypass for /api/mcp
    let is_mcp = req.uri().path().starts_with("/api/mcp");
    if is_mcp {
        if let Some(addr) = req
            .extensions()
            .get::<axum::extract::ConnectInfo<SocketAddr>>()
        {
            if addr.ip().is_loopback() {
                return next.run(req).await;
            }
        }
    }

    // Check Authorization: Bearer <token>
    if let Some(auth_header) = req.headers().get("authorization") {
        if let Ok(value) = auth_header.to_str() {
            if let Some(token) = value.strip_prefix("Bearer ") {
                if token == expected_token {
                    return next.run(req).await;
                }
            }
        }
    }

    // Check ?token= query param (for EventSource/SSE)
    if let Some(query) = req.uri().query() {
        for pair in query.split('&') {
            if let Some(token) = pair.strip_prefix("token=") {
                if token == expected_token {
                    return next.run(req).await;
                }
            }
        }
    }

    warn!(path = %req.uri().path(), "Unauthorized request");
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "Unauthorized", "message": "Valid authentication token required"})),
    )
        .into_response()
}

/// Middleware that adds no-cache headers and server ID to API responses.
async fn api_headers_middleware(
    State(state): State<AppState>,
    req: Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(
        "Cache-Control",
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert("Pragma", HeaderValue::from_static("no-cache"));
    headers.insert("Expires", HeaderValue::from_static("0"));
    if let Ok(val) = HeaderValue::from_str(&state.startup_id) {
        headers.insert("X-Server-ID", val);
    }
    response
}

/// Health check handler.
async fn health_handler() -> impl IntoResponse {
    Json(json!({
        "status": "ok",
        "timestamp": chrono::Utc::now().to_rfc3339(),
    }))
}

/// Builds the CORS layer allowing localhost and RFC 1918 private IPs.
fn cors_layer() -> tower_http::cors::CorsLayer {
    tower_http::cors::CorsLayer::new()
        .allow_origin(tower_http::cors::AllowOrigin::predicate(
            |origin: &HeaderValue, _req: &axum::http::request::Parts| {
                origin
                    .to_str()
                    .map(|o| is_allowed_origin(o))
                    .unwrap_or(false)
            },
        ))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(tower_http::cors::Any)
        .allow_credentials(false)
}

/// JSON 404 for paths that match no route.
async fn not_found_handler() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": "Not Found", "message": "The requested resource does not exist"})),
    )
}

/// Builds the application router. With a `public_dir`, paths outside `/api`
/// that match no file are served the SPA's `index.html`.
fn build_router(state: AppState, public_dir: Option<&std::path::Path>) -> Router {
    let mut api = Router::new()
        .route("/api/health", get(health_handler))
        .merge(routes::api_router())
        // Unknown API paths get a JSON 404, never the SPA's index.html.
        // Real routes win: static and `{param}` segments outrank a catch-all.
        .route("/api/{*rest}", any(not_found_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            api_headers_middleware,
        ));

    if state.auth_token.is_some() {
        api = api.layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));
    }

    // CORS must be applied before auth so preflight OPTIONS requests pass
    api = api.layer(cors_layer());

    // Static file serving for frontend
    let app = if let Some(dir) = public_dir {
        // SPA fallback: any path that is not a real file gets index.html with
        // status 200, so client-side routes (/specs, /board, ...) load
        // normally. `not_found_service` would serve it with a 404 instead.
        let index_html = dir.join("index.html");
        api.fallback_service(
            ServeDir::new(dir)
                .append_index_html_on_directories(true)
                .fallback(ServeFile::new(index_html)),
        )
    } else {
        api.fallback(not_found_handler)
    };

    app.with_state(state)
}

fn find_public_dir(is_binary_mode: bool) -> Option<std::path::PathBuf> {
    if is_binary_mode {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("public")))
            .filter(|p| p.exists())
    } else {
        std::env::current_dir()
            .ok()
            .map(|d| d.join("public"))
            .filter(|p| p.exists())
    }
}

/// Tries to find an available port starting from the given port.
async fn find_available_port(start: u16, max_attempts: u16) -> anyhow::Result<u16> {
    for i in 0..max_attempts {
        let port = start + i;
        let addr: SocketAddr = ([0, 0, 0, 0], port).into();
        match TcpListener::bind(addr).await {
            Ok(_) => return Ok(port),
            Err(_) => {
                info!("Port {port} is in use, trying next...");
            }
        }
    }
    anyhow::bail!(
        "No available port found in range {start}-{}",
        start + max_attempts - 1
    );
}

/// Main application entry point — called from the binary's main().
pub async fn run(args: impl Into<RunArgs>) -> anyhow::Result<()> {
    let args = args.into();
    let config = Config::load(args.port, args.database_path.as_deref());

    init_logging(&config.log_level);

    info!("Starting Agent Board API");
    info!(
        port = config.port,
        database_path = %config.database_path.display(),
        repos_base_dir = %config.repos_base_dir.display(),
        worktrees_dir = %config.worktrees_dir.display(),
        log_level = %config.log_level,
        "Configuration loaded"
    );

    config.ensure_database_dir()?;

    // Initialize encryption key (persisted alongside the database)
    let key_dir = config
        .database_path
        .parent()
        .expect("database_path must have a parent directory");
    services::encryption_service::init_encryption_key(key_dir);

    // Open database and run migrations
    let db = Database::open(&config.database_path)?;
    db.call(|conn| {
        crate::db::migrations::run_migrations(conn)?;
        Ok(())
    })
    .await?;

    // No agent survives a restart: specs a crashed or killed server left
    // `generating` would show "Generating" forever. Put them back to a status
    // they can be retried from. Not fatal if it fails.
    match db.call(services::spec_service::reset_interrupted_specs).await {
        Ok(0) => {}
        Ok(count) => warn!(count, "Reset specs interrupted by a server restart to draft/ready"),
        Err(e) => error!(error = %e, "Failed to reset specs interrupted by a server restart"),
    }

    // Auth token
    let auth_token = if config.auth_enabled {
        let token = generate_startup_token();
        info!("Authentication enabled");
        Some(token)
    } else {
        info!("Authentication disabled (dev mode)");
        None
    };

    let startup_id = uuid::Uuid::new_v4().to_string();
    let config = Arc::new(config);

    let (sse_emitter, persist_handle) = SSEEmitter::with_persistence(db.clone());
    let sse_emitter = Arc::new(sse_emitter);
    let data_emitter = Arc::new(DataEventEmitter::new());
    let mut agent_svc = AgentService::new(Arc::clone(&sse_emitter), Arc::clone(&data_emitter));
    agent_svc.set_db(db.clone());
    let agent_service = Arc::new(agent_svc);
    let git_service = Arc::new(GitService::new(Arc::clone(&config)));

    let state = AppState {
        db,
        config: Arc::clone(&config),
        auth_token: auth_token.clone(),
        startup_id,
        sse_emitter,
        data_emitter,
        agent_service,
        git_service,
    };

    let public_dir = find_public_dir(config.is_binary_mode);
    let app = build_router(state, public_dir.as_deref());

    // Find available port
    let port = find_available_port(config.port, 10).await?;
    if port != config.port {
        info!(
            "Default port {} was in use, using port {} instead",
            config.port, port
        );
    }

    let addr: SocketAddr = ([0, 0, 0, 0], port).into();
    let listener = TcpListener::bind(addr).await?;

    let lan_ip = get_lan_ip();
    let token_param = auth_token
        .as_ref()
        .map(|t| format!("?token={t}"))
        .unwrap_or_default();
    let local_url = format!("http://localhost:{port}{token_param}");
    let lan_url = format!("http://{lan_ip}:{port}{token_param}");

    println!();
    println!("  ┌──────────────────────────────────────────┐");
    println!("  │          agent-board is running           │");
    println!("  └──────────────────────────────────────────┘");
    println!();
    println!("  Local:   {local_url}");
    println!("  Network: {lan_url}");
    if auth_token.is_some() {
        println!("  Auth:    Enabled (token in URL)");
    } else {
        println!("  Auth:    DISABLED");
    }
    println!();
    println!("  Press Ctrl+C to stop");
    println!();

    info!("Server listening on {addr}");

    if !args.no_open {
        open_browser(&lan_url);
    }

    let serve_result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
        info!("Received shutdown signal, shutting down gracefully");
    })
    .await;

    if let Err(e) = serve_result {
        // Don't treat shutdown errors as fatal — this commonly happens on
        // Windows when the terminal is closed or Ctrl+C interrupts active connections.
        warn!("Server stopped with error: {e}");
    } else {
        info!("Server stopped");
    }

    // After serve completes, all AppState clones (including SSEEmitter Arcs) are dropped.
    // The persist_tx channel closes, causing the background loop to flush and exit.
    info!("Waiting for SSE event persistence to flush...");
    let _ = persist_handle.await;
    info!("SSE event persistence flushed");

    Ok(())
}

#[cfg(test)]
mod router_tests {
    //! Router-level checks for the SPA fallback and the API 404. They only
    //! request static files and unknown paths: no handler that touches a
    //! repository, git or an agent is reached.

    use super::*;
    use axum::body::Body;
    use std::path::{Path, PathBuf};
    use tower::ServiceExt;

    const INDEX_HTML: &str = "<!doctype html><title>agent-board</title>";

    /// Minimal state: in-memory DB, no auth, no SSE persistence.
    fn test_state(data_dir: &Path) -> AppState {
        let config = Arc::new(Config {
            port: 0,
            database_path: data_dir.join("unused.db"),
            repos_base_dir: data_dir.join("repos"),
            worktrees_dir: data_dir.join("worktrees"),
            spec_attachments_dir: data_dir.join("spec-attachments"),
            log_level: "error".to_string(),
            auth_enabled: false,
            is_binary_mode: false,
        });
        let db = Database::open(Path::new(":memory:")).unwrap();
        let sse_emitter = Arc::new(SSEEmitter::new());
        let data_emitter = Arc::new(DataEventEmitter::new());
        let agent_service = Arc::new(AgentService::new(
            Arc::clone(&sse_emitter),
            Arc::clone(&data_emitter),
        ));
        AppState {
            db,
            config: Arc::clone(&config),
            auth_token: None,
            startup_id: "test".to_string(),
            sse_emitter,
            data_emitter,
            agent_service,
            git_service: Arc::new(GitService::new(config)),
        }
    }

    /// A temporary `public/` dir with an index.html and one asset.
    fn temp_public_dir() -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("agent-board-router-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), INDEX_HTML).unwrap();
        std::fs::write(dir.join("assets").join("app.js"), "console.log(1)").unwrap();
        dir
    }

    async fn fetch(router: &Router, path: &str) -> (StatusCode, String) {
        let response = router
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn assert_json_404(path: &str, (status, body): (StatusCode, String)) {
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        let json: serde_json::Value = serde_json::from_str(&body)
            .unwrap_or_else(|_| panic!("{path} should return JSON, got: {body}"));
        assert_eq!(json["error"], "Not Found", "{path}");
    }

    #[tokio::test]
    async fn spa_routes_get_index_html_with_200() {
        let dir = temp_public_dir();
        let router = build_router(test_state(&dir), Some(&dir));

        for path in ["/", "/specs", "/board", "/specs/some-id/detail"] {
            let (status, body) = fetch(&router, path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert_eq!(body, INDEX_HTML, "{path}");
        }

        let (status, body) = fetch(&router, "/assets/app.js").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "console.log(1)");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unknown_api_paths_get_json_404_not_index_html() {
        let dir = temp_public_dir();
        let router = build_router(test_state(&dir), Some(&dir));

        for path in [
            "/api/does-not-exist",
            "/api/tasks/some-id/no-such-action",
            "/api/specs/some-id/no/such/path",
        ] {
            assert_json_404(path, fetch(&router, path).await);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn without_public_dir_everything_unknown_is_json_404() {
        let dir = std::env::temp_dir();
        let router = build_router(test_state(&dir), None);

        for path in ["/specs", "/api/does-not-exist"] {
            assert_json_404(path, fetch(&router, path).await);
        }
    }

    async fn upload(router: &Router, filename: &str) -> StatusCode {
        let boundary = "XBOUNDARYX";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\nhello\r\n--{boundary}--\r\n"
        );
        let request = Request::post("/api/specs/some-id/attachments")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(body))
            .unwrap();
        router.clone().oneshot(request).await.unwrap().status()
    }

    #[tokio::test]
    async fn attachment_upload_rejects_disallowed_types_with_400() {
        let dir = temp_public_dir();
        let router = build_router(test_state(&dir), Some(&dir));

        assert_eq!(upload(&router, "run.exe").await, StatusCode::BAD_REQUEST);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

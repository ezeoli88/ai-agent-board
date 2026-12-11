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
    let (run_finished_tx, run_finished_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut agent_svc = AgentService::new(Arc::clone(&sse_emitter), Arc::clone(&data_emitter));
    agent_svc.set_db(db.clone());
    agent_svc.set_run_finished_sender(run_finished_tx);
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

    // Starts a validation after each generate run. It holds a state clone,
    // and the state holds the channel's sender, so it never ends by itself:
    // it is stopped after serving, below.
    let run_listener = tokio::spawn(routes::spec_runs::handle_finished_runs(
        state.clone(),
        run_finished_rx,
    ));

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

    // Drop the listener's AppState clone too; otherwise the SSE emitter below
    // would stay alive and the persistence flush would wait forever.
    run_listener.abort();
    let _ = run_listener.await;

    // After serve completes, all AppState clones (including SSEEmitter Arcs) are dropped.
    // The persist_tx channel closes, causing the background loop to flush and exit.
    info!("Waiting for SSE event persistence to flush...");
    let _ = persist_handle.await;
    info!("SSE event persistence flushed");

    Ok(())
}

#[cfg(test)]
mod router_tests {
    //! Router-level checks: the SPA fallback, the API 404, attachment uploads,
    //! the spec generate/validate routes and the run-finished listener. Every
    //! request is refused or answered before a handler reaches a repository,
    //! git or an agent.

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

    // ------------------------------------------------------------------------
    // Spec generate / validate routes. Every request below is refused before
    // any agent or repository work. As a backstop, the repository is remote
    // and fake, so a run that got past its checks would still stop at the
    // workspace lookup, before an agent starts.
    // ------------------------------------------------------------------------

    use crate::models::sdd::{GapArtifact, GapKind, SpecStage, Validation, ValidationGap};
    use crate::models::spec::{CreateSpecInput, SpecStatus, UpdateSpecInput};
    use crate::services::spec_service;

    const STILL_RUNNING: &str = "The agent is still running for this spec. Wait for it to finish.";

    /// `test_state` with the production schema and repository `repo-1`.
    async fn migrated_test_state(data_dir: &Path) -> AppState {
        let state = test_state(data_dir);
        state
            .db
            .call(|conn| {
                crate::db::migrations::run_migrations(conn)?;
                conn.execute(
                    "INSERT INTO repositories (id, name, url) \
                     VALUES ('repo-1', 'Repo', 'https://example.invalid/router-tests.git')",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        state
    }

    /// Creates a spec and applies `update` (server-only fields included, as
    /// the services set them). Returns its id.
    async fn seed_spec(state: &AppState, update: UpdateSpecInput) -> String {
        state
            .db
            .call(move |conn| {
                let spec = spec_service::create_spec(
                    conn,
                    &CreateSpecInput {
                        repository_id: "repo-1".into(),
                        user_input: "Email alerts for failed runs".into(),
                        title: None,
                        agent_type: None,
                        agent_model: None,
                        agent_effort: None,
                    },
                )?;
                spec_service::update_spec(conn, &spec.id, &update)?;
                Ok(spec.id)
            })
            .await
            .unwrap()
    }

    async fn load_spec(state: &AppState, id: &str) -> crate::models::spec::Spec {
        let id = id.to_string();
        state
            .db
            .call(move |conn| spec_service::get_spec_by_id(conn, &id))
            .await
            .unwrap()
    }

    /// A spec in stage validate with a confirmed brief.
    fn validate_stage(status: SpecStatus) -> UpdateSpecInput {
        UpdateSpecInput {
            stage: Some(SpecStage::Validate),
            status: Some(status),
            brief: Some(Some("# Email alerts".into())),
            brief_confirmed_at: Some(Some("2026-12-11T00:00:00Z".into())),
            ..Default::default()
        }
    }

    fn current_validation() -> Validation {
        Validation {
            iteration: 1,
            coverage: 50,
            gaps: vec![ValidationGap {
                id: "V001".into(),
                kind: GapKind::Missing,
                artifact: GapArtifact::Tasks,
                description: "No task sends the email.".into(),
            }],
            covered: vec![],
            created_at: "2026-12-11T00:00:00Z".into(),
            stale: false,
        }
    }

    /// Sends `method path` with an optional JSON body; returns the status and
    /// the JSON response.
    async fn send(
        router: &Router,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
        let builder = Request::builder().method(method).uri(path);
        let request = match body {
            Some(json) => builder
                .header("content-type", "application/json")
                .body(Body::from(json.to_string())),
            None => builder.body(Body::empty()),
        }
        .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn validate_needs_a_generated_spec_and_tasks() {
        let dir = std::env::temp_dir();
        let state = migrated_test_state(&dir).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Ready)).await;
        let router = build_router(state, None);

        let (status, body) =
            send(&router, Method::POST, &format!("/api/specs/{id}/validate"), None).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["message"], "Generate the spec and tasks before validating.");
    }

    #[tokio::test]
    async fn override_validation_needs_a_validation() {
        let dir = std::env::temp_dir();
        let state = migrated_test_state(&dir).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Ready)).await;
        let router = build_router(state, None);

        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/api/specs/{id}/override-validation"),
            None,
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["message"], "Validate the spec before sending it anyway.");
    }

    #[tokio::test]
    async fn refine_runs_only_in_the_refine_stage() {
        let dir = std::env::temp_dir();
        let state = migrated_test_state(&dir).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Ready)).await;
        let router = build_router(state.clone(), None);

        let (status, body) =
            send(&router, Method::POST, &format!("/api/specs/{id}/refine"), None).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["message"],
            "Only a spec in the refine stage can run refine (stage: validate)."
        );
        assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Ready);
    }

    #[tokio::test]
    async fn feedback_while_a_generate_or_validate_run_is_running_is_a_conflict() {
        let dir = std::env::temp_dir();
        let state = migrated_test_state(&dir).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Generating)).await;
        let router = build_router(state.clone(), None);

        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/api/specs/{id}/feedback"),
            Some(json!({ "message": "Add a task for the toggle" })),
        )
        .await;

        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["message"], STILL_RUNNING);
        // The message is not stored: the user sends it again once the run ends.
        assert!(load_spec(&state, &id).await.generate_messages.is_empty());
    }

    #[tokio::test]
    async fn editing_the_spec_text_while_a_run_is_running_is_a_conflict() {
        let dir = std::env::temp_dir();
        let state = migrated_test_state(&dir).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Generating)).await;
        let router = build_router(state.clone(), None);

        let (status, body) = send(
            &router,
            Method::PATCH,
            &format!("/api/specs/{id}"),
            Some(json!({ "final_spec": "# Edited" })),
        )
        .await;

        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["message"], STILL_RUNNING);
        assert_eq!(load_spec(&state, &id).await.final_spec, None);
    }

    #[tokio::test]
    async fn editing_the_spec_text_after_a_validation_marks_it_stale() {
        let dir = std::env::temp_dir();
        let state = migrated_test_state(&dir).await;
        let id = seed_spec(
            &state,
            UpdateSpecInput {
                validation: Some(Some(current_validation())),
                validation_override: Some(Some(crate::models::sdd::ValidationOverride {
                    iteration: 1,
                    at: "2026-12-11T00:00:00Z".into(),
                })),
                ..validate_stage(SpecStatus::Ready)
            },
        )
        .await;
        let router = build_router(state, None);

        let (status, body) = send(
            &router,
            Method::PATCH,
            &format!("/api/specs/{id}"),
            Some(json!({ "final_spec": "# Edited" })),
        )
        .await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["final_spec"], "# Edited");
        assert_eq!(body["validation"]["stale"], true);
        assert_eq!(body["validation"]["iteration"], 1);
        assert!(body["validation_override"].is_null(), "{body}");
    }

    // ------------------------------------------------------------------------
    // Confirm brief
    // ------------------------------------------------------------------------

    /// A refine spec whose agent proposed a brief with every category clear:
    /// ready to confirm.
    fn proposed_brief(agent_type: Option<&str>) -> UpdateSpecInput {
        use crate::models::sdd::{BriefCategories, BriefState, CategoryState};
        let clear = CategoryState::Clear;
        UpdateSpecInput {
            agent_type: Some(agent_type.map(String::from)),
            status: Some(SpecStatus::Ready),
            brief: Some(Some("# Email alerts".into())),
            brief_state: Some(Some(BriefState {
                categories: BriefCategories {
                    problem: clear,
                    user: clear,
                    done_criteria: clear,
                    out_of_scope: clear,
                    constraints: clear,
                    ui_flow: clear,
                },
                security_findings: vec![],
            })),
            ..Default::default()
        }
    }

    /// Asserts the spec is still an unconfirmed, idle refine spec and its log
    /// is empty.
    async fn assert_confirm_changed_nothing(state: &AppState, id: &str) {
        let spec = load_spec(state, id).await;
        assert_eq!(spec.stage, SpecStage::Refine);
        assert_eq!(spec.status, SpecStatus::Ready);
        assert_eq!(spec.brief.as_deref(), Some("# Email alerts"));
        assert_eq!(spec.brief_confirmed_at, None);
        assert!(state.sse_emitter.get_history(id).await.is_empty());
    }

    #[tokio::test]
    async fn confirm_while_an_earlier_agent_is_tracked_is_a_conflict() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_spec(&state, proposed_brief(None)).await;
        state.agent_service.track_for_test(&id).await;
        let router = build_router(state.clone(), None);

        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/api/specs/{id}/confirm-brief"),
            Some(json!({ "brief": null })),
        )
        .await;

        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["message"], STILL_RUNNING);
        assert_confirm_changed_nothing(&state, &id).await;
    }

    #[tokio::test]
    async fn confirm_refused_by_an_unavailable_agent_changes_nothing() {
        let state = migrated_test_state(&unique_data_dir()).await;
        // MiniMax cannot run specs: the confirm is refused at its first check.
        let id = seed_spec(&state, proposed_brief(Some("minimax"))).await;
        let router = build_router(state.clone(), None);

        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/api/specs/{id}/confirm-brief"),
            Some(json!({ "brief": "# Email alerts, edited" })),
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["message"],
            "minimax can't run specs read-only. Pick Claude Code, Codex, Copilot or Gemini."
        );
        // The edit is not saved either.
        assert_confirm_changed_nothing(&state, &id).await;
    }

    // ------------------------------------------------------------------------
    // Run-finished listener (auto-validate)
    // ------------------------------------------------------------------------

    use crate::agent::AgentEntityContext;
    use crate::models::sdd::GeneratedTask;
    use crate::utils::SSEEventType;

    /// A generated spec with one task, ready in stage validate and never
    /// validated: what a successful generate run leaves behind.
    fn generated(agent_type: Option<&str>) -> UpdateSpecInput {
        UpdateSpecInput {
            agent_type: Some(agent_type.map(String::from)),
            draft_spec: Some(Some("# Email alerts\n\n## User stories".into())),
            generated_tasks: Some(vec![GeneratedTask {
                id: "T001".into(),
                title: "Confirm a green baseline".into(),
                description: "Run the tests.".into(),
                user_story: None,
                touches: vec!["package.json".into()],
            }]),
            ..validate_stage(SpecStatus::Ready)
        }
    }

    /// Feeds `contexts` to the listener, closes the channel and waits for it
    /// to drain.
    async fn run_listener(state: &AppState, contexts: Vec<AgentEntityContext>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        for ctx in contexts {
            tx.send(ctx).unwrap();
        }
        drop(tx);
        routes::spec_runs::handle_finished_runs(state.clone(), rx).await;
    }

    #[tokio::test]
    async fn listener_reports_a_validation_that_cannot_start() {
        let dir = std::env::temp_dir();
        let state = migrated_test_state(&dir).await;
        // MiniMax cannot run specs: the run is refused at its first check.
        let id = seed_spec(&state, generated(Some("minimax"))).await;

        run_listener(&state, vec![AgentEntityContext::Spec { spec_id: id.clone() }]).await;

        let errors: Vec<String> = state
            .sse_emitter
            .get_history(&id)
            .await
            .into_iter()
            .filter(|e| matches!(e.event_type, SSEEventType::Error))
            .map(|e| e.data["message"].as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("Could not start validation: "),
            "{}",
            errors[0]
        );
        assert!(errors[0].contains("minimax"), "{}", errors[0]);
        let spec = load_spec(&state, &id).await;
        assert_eq!(spec.status, SpecStatus::Ready);
        assert!(spec.validation.is_none());
    }

    #[tokio::test]
    async fn listener_ignores_tasks_and_specs_that_need_no_validation() {
        let dir = std::env::temp_dir();
        let state = migrated_test_state(&dir).await;
        // Already validated, so nothing to do (and no agent may start).
        let validated = seed_spec(
            &state,
            UpdateSpecInput {
                validation: Some(Some(current_validation())),
                ..generated(None)
            },
        )
        .await;
        // A refine run ended: refine has no follow-up run.
        let refining = seed_spec(&state, UpdateSpecInput::default()).await;

        run_listener(
            &state,
            vec![
                AgentEntityContext::Task { task_id: "task-1".into() },
                AgentEntityContext::Spec { spec_id: validated.clone() },
                AgentEntityContext::Spec { spec_id: refining.clone() },
                AgentEntityContext::Spec { spec_id: "deleted-spec".into() },
            ],
        )
        .await;

        for id in [&validated, &refining, "task-1", "deleted-spec"] {
            assert!(state.sse_emitter.get_history(id).await.is_empty(), "{id}");
        }
        assert_eq!(load_spec(&state, &validated).await.status, SpecStatus::Ready);
        assert_eq!(load_spec(&state, &refining).await.status, SpecStatus::Draft);
    }

    // ------------------------------------------------------------------------
    // Spec log stream replay for a failed or cancelled spec
    // ------------------------------------------------------------------------

    use crate::services::task_event_service::{self, PersistEvent};
    use crate::utils::SSEEvent;

    /// A fresh data dir path per test (nothing is written to it).
    fn unique_data_dir() -> PathBuf {
        std::env::temp_dir().join(format!("agent-board-spec-log-test-{}", uuid::Uuid::new_v4()))
    }

    fn status_event(status: &str) -> SSEEvent {
        SSEEvent { event_type: SSEEventType::Status, data: json!({ "status": status }) }
    }

    fn error_event(message: &str) -> SSEEvent {
        SSEEvent { event_type: SSEEventType::Error, data: json!({ "message": message }) }
    }

    fn log_event(message: &str) -> SSEEvent {
        SSEEvent {
            event_type: SSEEventType::Log,
            data: json!({ "timestamp": "t", "level": "info", "message": message }),
        }
    }

    /// Stores `events` as `event_logs` rows only, as a restarted server finds
    /// them (its in-memory history is empty).
    async fn persist_events(state: &AppState, spec_id: &str, events: Vec<SSEEvent>) {
        let rows: Vec<PersistEvent> = events
            .into_iter()
            .map(|event| PersistEvent {
                entity_id: spec_id.to_string(),
                entity_type: "spec".into(),
                event,
                timestamp: "2026-12-11T00:00:00Z".into(),
            })
            .collect();
        state
            .db
            .call(move |conn| task_event_service::insert_events(conn, &rows))
            .await
            .unwrap();
    }

    /// The `(event, data)` pairs of a finished SSE body.
    fn sse_events(body: &str) -> Vec<(String, serde_json::Value)> {
        body.split("\n\n")
            .filter_map(|block| {
                let field = |name: &str| {
                    block
                        .lines()
                        .find_map(|l| l.strip_prefix(name).map(|v| v.trim_start().to_string()))
                };
                let event = field("event:")?;
                let data = serde_json::from_str(&field("data:")?).unwrap_or(serde_json::Value::Null);
                Some((event, data))
            })
            .collect()
    }

    /// The `message` of every `kind` event the log stream of `id` sends.
    async fn replayed_messages(state: &AppState, id: &str, kind: &str) -> Vec<String> {
        let router = build_router(state.clone(), None);
        // A terminal spec's stream ends after the replay.
        let (status, body) = fetch(&router, &format!("/api/specs/{id}/logs")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sse_events(&body)
            .into_iter()
            .filter(|(event, _)| event == kind)
            .map(|(_, data)| data["message"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    async fn replayed_errors(state: &AppState, id: &str) -> Vec<String> {
        replayed_messages(state, id, "error").await
    }

    fn chat_event(content: &str) -> SSEEvent {
        SSEEvent {
            event_type: SSEEventType::ChatMessage,
            data: json!({ "id": content, "role": "assistant", "content": content, "timestamp": "t" }),
        }
    }

    /// The `content` of every chat message the log stream of `id` replays.
    async fn replayed_chat(state: &AppState, id: &str) -> Vec<String> {
        let router = build_router(state.clone(), None);
        let (status, body) = fetch(&router, &format!("/api/specs/{id}/logs")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sse_events(&body)
            .into_iter()
            .filter(|(event, _)| event == "chat_message")
            .map(|(_, data)| data["content"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    #[tokio::test]
    async fn log_stream_replays_only_the_latest_runs_output() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Ready)).await;
        for event in [
            status_event("generating"),
            log_event("FIRST RUN LOG"),
            chat_event("FIRST RUN CHAT"),
            status_event("ready"),
            status_event("generating"),
            log_event("SECOND RUN LOG"),
            chat_event("SECOND RUN CHAT"),
            status_event("ready"),
        ] {
            state.sse_emitter.store_event_no_persist(&id, event).await;
        }

        assert_eq!(replayed_messages(&state, &id, "log").await, vec!["SECOND RUN LOG"]);
        assert_eq!(replayed_chat(&state, &id).await, vec!["SECOND RUN CHAT"]);
    }

    #[tokio::test]
    async fn log_stream_without_a_run_start_replays_everything() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Ready)).await;
        // After a restart, from rows stored before runs recorded their start.
        persist_events(
            &state,
            &id,
            vec![log_event("OLD LOG"), chat_event("OLD CHAT"), log_event("NEWER LOG")],
        )
        .await;

        assert_eq!(
            replayed_messages(&state, &id, "log").await,
            vec!["OLD LOG", "NEWER LOG"]
        );
        assert_eq!(replayed_chat(&state, &id).await, vec!["OLD CHAT"]);
    }

    #[tokio::test]
    async fn log_stream_replays_the_failure_reason_of_the_last_run() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Failed)).await;
        for event in [
            status_event("generating"),
            error_event("OLDER RUN ERROR"),
            status_event("failed"),
            status_event("generating"),
            log_event("Reading the repository"),
            error_event("Validate output was invalid: missing VALIDATION block"),
            status_event("failed"),
        ] {
            state.sse_emitter.store_event_no_persist(&id, event).await;
        }

        assert_eq!(
            replayed_errors(&state, &id).await,
            vec!["Validate output was invalid: missing VALIDATION block"]
        );
    }

    #[tokio::test]
    async fn log_stream_says_the_run_failed_when_it_stored_no_error() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Failed)).await;
        // After a restart: only the stored rows, whose last run has no error
        // (an earlier run's error must not be reused).
        persist_events(
            &state,
            &id,
            vec![
                status_event("generating"),
                error_event("OLDER RUN ERROR"),
                status_event("failed"),
                status_event("generating"),
                log_event("Reading the repository"),
                status_event("failed"),
            ],
        )
        .await;

        assert_eq!(replayed_errors(&state, &id).await, vec!["Agent run failed"]);
        // The stored rows were read (a log line is replayed from them).
        assert_eq!(
            replayed_messages(&state, &id, "log").await,
            vec!["Reading the repository"]
        );
    }

    #[tokio::test]
    async fn log_stream_replays_why_a_restart_failed_the_run() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Generating)).await;
        // The run was going when the server stopped.
        persist_events(&state, &id, vec![status_event("generating"), log_event("Reading the repository")])
            .await;

        state
            .db
            .call(spec_service::reset_interrupted_specs)
            .await
            .unwrap();

        assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Failed);
        assert_eq!(
            replayed_errors(&state, &id).await,
            vec![spec_service::INTERRUPTED_RUN_MESSAGE]
        );
    }

    /// Runner options that never run: every test that passes them has the
    /// agent service refuse the start first.
    fn unused_runner_options(id: &str) -> crate::services::agent_service::RunnerOptions {
        crate::services::agent_service::RunnerOptions::CLI(crate::agent::CLIRunnerOptions {
            entity_id: id.to_string(),
            agent_type: crate::agent::AgentType::ClaudeCode,
            prompt: String::new(),
            model: None,
            effort: None,
            cwd: unique_data_dir(),
            env: std::collections::HashMap::new(),
            plan_only: true,
            read_dirs: vec![],
        })
    }

    /// A run that never starts (see [`unused_runner_options`]) carrying `warnings`.
    fn unused_run(id: &str, warnings: Vec<String>) -> routes::specs::SpecRun {
        routes::specs::SpecRun { runner_options: unused_runner_options(id), warnings }
    }

    #[tokio::test]
    async fn dropped_model_warnings_are_replayed_after_the_run_boundary() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_spec(&state, validate_stage(SpecStatus::Generating)).await;
        state.agent_service.track_for_test(&id).await;
        let warning = "Model 'old-model' is not available for Claude Code; running with the agent's default model instead.";

        routes::specs::start_spec_agent(
            &state,
            &id,
            SpecStatus::Ready,
            unused_run(&id, vec![warning.to_string()]),
        )
        .await
        .unwrap_err();

        let history = state.sse_emitter.get_history(&id).await;
        let kinds: Vec<_> = history.iter().map(|e| e.event_type.clone()).collect();
        assert_eq!(
            kinds,
            vec![SSEEventType::Status, SSEEventType::Log, SSEEventType::Error],
            "{history:?}"
        );
        assert_eq!(history[0].data["status"], "generating");
        assert_eq!(history[1].data["level"], "warn");
        assert_eq!(history[1].data["message"], warning);

        // The stored run replays the warning (it follows the run boundary).
        state
            .db
            .call({
                let id = id.clone();
                move |conn| {
                    let failed = UpdateSpecInput { status: Some(SpecStatus::Failed), ..Default::default() };
                    spec_service::update_spec(conn, &id, &failed)
                }
            })
            .await
            .unwrap();
        assert_eq!(replayed_messages(&state, &id, "log").await, vec![warning]);
    }

    #[tokio::test]
    async fn a_failed_agent_start_is_stored_as_the_runs_failure_reason() {
        let state = migrated_test_state(&unique_data_dir()).await;
        // As a `begin_*` claim leaves it, while an earlier agent is still tracked.
        let id = seed_spec(&state, validate_stage(SpecStatus::Generating)).await;
        state.agent_service.track_for_test(&id).await;

        let err = routes::specs::start_spec_agent(
            &state,
            &id,
            SpecStatus::Ready,
            unused_run(&id, vec![]),
        )
        .await
        .unwrap_err();

        let expected = format!("Could not start the agent: {err}");
        let errors: Vec<String> = state
            .sse_emitter
            .get_history(&id)
            .await
            .into_iter()
            .filter(|e| matches!(e.event_type, SSEEventType::Error))
            .map(|e| e.data["message"].as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(errors, vec![expected.clone()]);

        // Stored after the run's start, so a reload of the failed spec shows it.
        let spec_id = id.clone();
        state
            .db
            .call(move |conn| {
                let failed = UpdateSpecInput { status: Some(SpecStatus::Failed), ..Default::default() };
                spec_service::update_spec(conn, &spec_id, &failed)
            })
            .await
            .unwrap();
        assert_eq!(replayed_errors(&state, &id).await, vec![expected]);
    }

    #[tokio::test]
    async fn log_stream_says_the_run_was_canceled_when_it_stored_no_error() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_spec(
            &state,
            UpdateSpecInput {
                stage: Some(SpecStage::Generate),
                ..validate_stage(SpecStatus::Cancelled)
            },
        )
        .await;

        assert_eq!(replayed_errors(&state, &id).await, vec!["Agent run canceled by user"]);
    }
}

pub mod agent;
pub mod config;
pub mod db;
pub mod error;
pub mod mcp;
pub mod models;
pub mod routes;
pub mod services;
mod serving;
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

/// No agent survives a restart: rows a crashed or killed server left
/// `planning`, `coding` or `generating` would show as running forever. Put them
/// back to a status they can be retried from. Spec chains go first: their tasks
/// and PR cards are settled (a PR card cut while creating its PR returns to review)
/// and their specs released (`failed`, or `ready` with a PR card). Then every
/// other spec run is reset; that reset leaves sent specs
/// alone, so a chain is never processed twice. Last, the standard tasks whose
/// agent worked become `failed`. No step is fatal.
async fn reset_interrupted_runs(db: &Database) {
    match db.call(services::spec_chain_service::reset_interrupted_chains).await {
        Ok(changed) if changed.is_empty() => {}
        Ok(changed) => warn!(count = changed.len(), "Settled spec chain runs interrupted by a server restart"),
        Err(e) => error!(error = %e, "Failed to reset spec chains interrupted by a server restart"),
    }
    match db.call(services::spec_service::reset_interrupted_specs).await {
        Ok(0) => {}
        Ok(count) => warn!(count, "Reset specs interrupted by a server restart to draft/ready"),
        Err(e) => error!(error = %e, "Failed to reset specs interrupted by a server restart"),
    }
    match db.call(services::task_service::reset_interrupted_tasks).await {
        Ok(reset) if reset.is_empty() => {}
        Ok(reset) => warn!(count = reset.len(), "Reset tasks interrupted by a server restart to failed"),
        Err(e) => error!(error = %e, "Failed to reset tasks interrupted by a server restart"),
    }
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

    reset_interrupted_runs(&db).await;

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

    // Starts a validation after each generate run, and moves a spec's chain
    // on after each of its task runs. It holds a state clone, and the state
    // holds the channel's sender, so it never ends by itself: it is stopped
    // after serving, below.
    let run_listener = tokio::spawn(routes::spec_runs::handle_finished_runs(
        state.clone(),
        run_finished_rx,
    ));
    tokio::spawn(routes::spec_runs::sweep_plan_dirs(state.clone()));

    let public_dir = find_public_dir(config.is_binary_mode);
    let app = build_router(state, public_dir.as_deref());

    let listener = serving::listen_from(config.port, 10)?;
    let addr = listener.local_addr()?;
    let port = addr.port();
    if port != config.port {
        info!(
            "Default port {} was in use, using port {} instead",
            config.port, port
        );
    }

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

    let serve_result = serving::serve(listener, app, async {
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

    // After serve completes, all AppState clones (including SSEEmitter Arcs) are dropped,
    // except those of the runs still in progress. The persist_tx channel closes, causing
    // the background loop to flush and exit.
    info!("Waiting for SSE event persistence to flush...");
    serving::flush_events(persist_handle).await;

    Ok(())
}

#[cfg(test)]
mod router_tests {
    //! Router-level checks: the SPA fallback, the API 404, attachment uploads,
    //! the spec generate/validate routes, the run-finished listener, and Send
    //! to Tasks with its chain driver, retry, cancel, the guards on sent specs
    //! and the conflicts of a spec's PR. Outside `chain`, every request is
    //! refused or answered before a handler reaches a repository, git or an
    //! agent; the `chain` tests run git only in throwaway repos under the OS
    //! temp dir and capture agent starts instead of running agents.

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
            spec_worktrees_dir: data_dir.join("spec-worktrees"),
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
        assert_eq!(body["message"], "Write the spec and tasks before checking for gaps.");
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
        assert_eq!(body["message"], "Check the spec for gaps before accepting them.");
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
            errors[0].starts_with("Could not start checking for gaps: "),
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
            error_event("The agent's output was invalid: missing VALIDATION block"),
            status_event("failed"),
        ] {
            state.sse_emitter.store_event_no_persist(&id, event).await;
        }

        assert_eq!(
            replayed_errors(&state, &id).await,
            vec!["The agent's output was invalid: missing VALIDATION block"]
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
        routes::specs::SpecRun { runner_options: unused_runner_options(id), reading: None, warnings, plan_dir: None }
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

    // ------------------------------------------------------------------------
    // Task log stream replay: where each earlier run stopped
    // ------------------------------------------------------------------------

    use crate::models::task::{TaskStatus, UpdateTaskInput};
    use crate::services::task_service;

    /// A standard task in `status`, with `error` as its error.
    async fn seed_task(state: &AppState, status: TaskStatus, error: &str) -> String {
        let error = error.to_string();
        state
            .db
            .call(move |conn| {
                let input = task_service::CreateTaskServiceInput {
                    repository_id: Some("repo-1".into()),
                    user_input: Some("Add a health check".into()),
                    ..Default::default()
                };
                let task = task_service::create_task(conn, &input)?;
                let update = UpdateTaskInput {
                    status: Some(status),
                    error: Some(Some(error)),
                    ..Default::default()
                };
                task_service::update_task(conn, &task.id, &update)?;
                Ok(task.id)
            })
            .await
            .unwrap()
    }

    /// What the log stream of a finished task sends after `history`: each
    /// event with its data, a chat message with its text only.
    async fn task_replay(state: &AppState, id: &str, history: Vec<SSEEvent>) -> Vec<(String, serde_json::Value)> {
        for event in history {
            state.sse_emitter.store_event_no_persist(id, event).await;
        }
        let router = build_router(state.clone(), None);
        let (status, body) = fetch(&router, &format!("/api/tasks/{id}/logs")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sse_events(&body)
            .into_iter()
            .map(|(event, data)| match event.as_str() {
                "chat_message" => (event, data["content"].clone()),
                _ => (event, data),
            })
            .collect()
    }

    fn sent(event: &str, data: serde_json::Value) -> (String, serde_json::Value) {
        (event.to_string(), data)
    }

    #[tokio::test]
    async fn task_log_stream_replays_where_each_earlier_run_stopped() {
        let state = migrated_test_state(&unique_data_dir()).await;
        let id = seed_task(&state, TaskStatus::Failed, "tests broke").await;
        let history = vec![
            status_event("coding"),
            chat_event("FIRST RUN"),
            error_event("Task canceled by user"),
            status_event("canceled"),
            status_event("coding"),
            chat_event("SECOND RUN"),
            status_event("merge_conflicts"),
            error_event("2 files conflict"),
            status_event("coding"),
            chat_event("THIRD RUN"),
            error_event("tests broke"),
            status_event("failed"),
        ];

        assert_eq!(
            task_replay(&state, &id, history).await,
            vec![
                sent("chat_message", json!("FIRST RUN")),
                sent("error", json!({ "message": "Task canceled by user", "replayed": true, "status": "canceled" })),
                sent("chat_message", json!("SECOND RUN")),
                sent("error", json!({ "message": "2 files conflict", "replayed": true, "status": "merge_conflicts" })),
                sent("chat_message", json!("THIRD RUN")),
                // The last run's error once: as the end of the replay tells it
                sent("status", json!({ "status": "failed" })),
                sent("error", json!({ "message": "tests broke" })),
            ]
        );
    }

    #[tokio::test]
    async fn task_log_stream_keeps_an_earlier_runs_error_that_the_last_run_did_not_store() {
        let state = migrated_test_state(&unique_data_dir()).await;
        // The last run failed the same way, but stored no error (the server stopped in it)
        let id = seed_task(&state, TaskStatus::Failed, "tests broke").await;
        let history = vec![
            status_event("coding"),
            error_event("tests broke"),
            status_event("failed"),
            status_event("coding"),
            chat_event("RETRY"),
        ];

        assert_eq!(
            task_replay(&state, &id, history).await,
            vec![
                sent("error", json!({ "message": "tests broke", "replayed": true, "status": "failed" })),
                sent("chat_message", json!("RETRY")),
                sent("status", json!({ "status": "failed" })),
                sent("error", json!({ "message": "tests broke" })),
            ]
        );
    }

    // ------------------------------------------------------------------------
    // Send to Tasks, the chain driver and the startup reset
    // ------------------------------------------------------------------------

    /// The checkout is a `TestRepo` under the OS temp dir, registered as
    /// `repo-1`'s local path. The agent service captures every start instead
    /// of running an agent, so no test here spawns one.
    mod chain {
        mod cancel;
        mod changes;
        mod checks;
        mod conflicts;
        mod merge_local;
        mod planning;
        mod review;
        mod stop;
        mod user_commits;

        use super::*;
        use crate::models::task::{Task, TaskKind, TaskStatus};
        use crate::routes::tasks::{create_claimed_pr, SpecPr};
        use crate::services::agent_service::CapturedStart;
        use crate::services::checkout_git::{self, test_support::TestRepo};
        use crate::services::spec_chain_service::{self, SendPlan};
        use crate::services::task_service;

        const SPEC_DOC: &str = "# Email alerts\n\n## User stories\n- US-1: the owner gets an email\n\n## Out of scope (v1)\n- SMS\n\n## Approach\nA queue.\n\n## Project commands\n- install: `npm ci`\n- test: `npm test`\n- lint: N/A — no linter\n- build: `npm run build`\n";

        const DIRTY: &str = "The checkout has uncommitted changes. Commit or stash them first.";

        /// `test_state` whose repository `repo-1` is `repo`'s checkout, with
        /// agent starts captured.
        async fn chain_state(repo: &TestRepo) -> AppState {
            let state = test_state(&unique_data_dir());
            let url = format!("file://{}", repo.path().display());
            state
                .db
                .call(move |conn| {
                    crate::db::migrations::run_migrations(conn)?;
                    conn.execute(
                        "INSERT INTO repositories (id, name, url) VALUES ('repo-1', 'Repo', ?1)",
                        [&url],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
            state.agent_service.capture_starts_for_test();
            state
        }

        fn generated_task(n: usize) -> GeneratedTask {
            GeneratedTask {
                id: format!("T{n:03}"),
                title: format!("Task {n}"),
                description: format!("Do {n}"),
                user_story: None,
                touches: vec![format!("src/t{n}.rs")],
            }
        }

        /// A validated spec with `n` tasks and no gaps: ready to send.
        fn sendable(n: usize) -> UpdateSpecInput {
            UpdateSpecInput {
                draft_spec: Some(Some(SPEC_DOC.into())),
                generated_tasks: Some((1..=n).map(generated_task).collect()),
                validation: Some(Some(Validation {
                    iteration: 1,
                    coverage: 100,
                    gaps: vec![],
                    covered: vec![],
                    created_at: "2026-12-11T00:00:00Z".into(),
                    stale: false,
                })),
                ..validate_stage(SpecStatus::Ready)
            }
        }

        async fn post_send(state: &AppState, id: &str) -> (StatusCode, serde_json::Value) {
            let router = build_router(state.clone(), None);
            send(&router, Method::POST, &format!("/api/specs/{id}/send"), None).await
        }

        async fn chain_tasks(state: &AppState, spec_id: &str) -> Vec<Task> {
            let id = spec_id.to_string();
            state.db.call(move |conn| task_service::list_spec_tasks(conn, &id)).await.unwrap()
        }

        async fn load_task(state: &AppState, id: &str) -> Task {
            let id = id.to_string();
            state.db.call(move |conn| task_service::get_task_by_id(conn, &id)).await.unwrap()
        }

        fn current_branch(repo: &TestRepo) -> String {
            repo.git(&["symbolic-ref", "--short", "HEAD"])
        }

        fn head(repo: &TestRepo) -> String {
            repo.git(&["rev-parse", "HEAD"])
        }

        fn captured(state: &AppState) -> Vec<CapturedStart> {
            state.agent_service.captured_starts()
        }

        /// A sent spec with `n` tasks whose checkout is on its spec branch,
        /// as the send route leaves it before the driver runs. Returns the
        /// spec id, its tasks and the base commit.
        async fn sent_chain(state: &AppState, repo: &TestRepo, n: usize) -> (String, Vec<Task>, String) {
            let id = seed_spec(state, sendable(n)).await;
            let branch = spec_chain_service::spec_branch_name(&load_spec(state, &id).await);
            let base = head(repo);
            let plan = SendPlan {
                branch_name: branch.clone(),
                base_branch: "main".into(),
                base_commit: base.clone(),
            };
            let spec_id = id.clone();
            let tasks = state
                .db
                .call(move |conn| spec_chain_service::begin_send(conn, &spec_id, &plan))
                .await
                .unwrap();
            repo.git(&["switch", "-q", "-c", &branch]);
            (id, tasks, base)
        }

        /// Records `task`'s run as the completion handler does after a
        /// successful run: its file committed, the task `done`. Returns the sha.
        async fn commit_task(state: &AppState, repo: &TestRepo, task: &Task) -> String {
            let order = task.spec_order.unwrap();
            repo.write(&format!("src/t{order}.rs"), "done\n");
            let sha = repo.commit(&format!("T{order:03} · {}", task.title));
            let (id, commit) = (task.id.clone(), sha.clone());
            let recorded = state
                .db
                .call(move |conn| spec_chain_service::record_task_committed(conn, &id, &commit, "{}", &[]))
                .await
                .unwrap();
            assert!(recorded);
            sha
        }

        /// The listener told that `task_id`'s run ended.
        async fn run_finished(state: &AppState, task_id: &str) {
            run_listener(state, vec![AgentEntityContext::Task { task_id: task_id.to_string() }]).await;
        }

        /// Waits (up to 10 s) for `done`: the send route drives the chain on
        /// its own task.
        async fn wait_until<F, Fut>(what: &str, mut done: F)
        where
            F: FnMut() -> Fut,
            Fut: std::future::Future<Output = bool>,
        {
            for _ in 0..400 {
                if done().await {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            panic!("timed out waiting for {what}");
        }

        fn events(history: &[SSEEvent], kind: SSEEventType, field: &str) -> Vec<String> {
            history
                .iter()
                .filter(|e| e.event_type == kind)
                .map(|e| e.data[field].as_str().unwrap_or_default().to_string())
                .collect()
        }

        async fn statuses(state: &AppState, id: &str) -> Vec<String> {
            events(&state.sse_emitter.get_history(id).await, SSEEventType::Status, "status")
        }

        async fn errors(state: &AppState, id: &str) -> Vec<String> {
            events(&state.sse_emitter.get_history(id).await, SSEEventType::Error, "message")
        }

        /// Asserts a refused send changed nothing: no tasks, the spec still
        /// validated and ready with no send fields, the checkout still on
        /// `main`, no agent.
        async fn assert_send_changed_nothing(state: &AppState, repo: &TestRepo, id: &str) {
            assert!(chain_tasks(state, id).await.is_empty());
            let spec = load_spec(state, id).await;
            assert_eq!((spec.stage, spec.status), (SpecStage::Validate, SpecStatus::Ready));
            assert_eq!(spec.branch_name, None);
            assert_eq!(spec.base_branch, None);
            assert_eq!(spec.base_commit, None);
            assert_eq!(spec.pr_task_id, None);
            assert_eq!(current_branch(repo), "main");
            assert!(captured(state).is_empty());
        }

        // ------------------------------------------------------------- send

        #[tokio::test]
        async fn send_creates_the_tasks_switches_to_the_spec_branch_and_starts_t001() {
            let repo = TestRepo::new();
            let base = head(&repo);
            let state = chain_state(&repo).await;
            let id = seed_spec(&state, sendable(3)).await;
            let mut changes = state.data_emitter.subscribe();

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["id"], id.as_str());
            assert_eq!(body["stage"], "sent");
            assert_eq!(body["status"], "generating");
            let spec = load_spec(&state, &id).await;
            let branch = spec_chain_service::spec_branch_name(&spec);
            assert!(branch.starts_with("spec/email-alerts-for-failed-runs-"), "{branch}");
            assert_eq!(spec.branch_name.as_deref(), Some(branch.as_str()));
            assert_eq!(spec.base_branch.as_deref(), Some("main"));
            assert_eq!(spec.base_commit.as_deref(), Some(base.as_str()));
            assert_eq!(current_branch(&repo), branch);
            assert_eq!(head(&repo), base);

            let mut seen = Vec::new();
            while let Ok(c) = changes.try_recv() {
                seen.push((c.entity, c.action, c.id.unwrap_or_default()));
            }
            assert!(seen.contains(&("spec".into(), "updated".into(), id.clone())), "{seen:?}");

            wait_until("T001 to start", || async { !captured(&state).is_empty() }).await;
            let tasks = chain_tasks(&state, &id).await;
            assert_eq!(tasks.len(), 3);
            for (i, task) in tasks.iter().enumerate() {
                assert_eq!(task.kind, TaskKind::SpecTask);
                assert_eq!(task.spec_order, Some(i as i64 + 1));
                assert_eq!(task.title, format!("Task {}", i + 1));
                assert_eq!(task.branch_name.as_deref(), Some(branch.as_str()));
                assert!(seen.contains(&("task".into(), "created".into(), task.id.clone())), "{seen:?}");
            }
            assert_eq!(tasks[0].status, TaskStatus::Coding);
            assert_eq!(tasks[0].base_commit.as_deref(), Some(base.as_str()));
            assert_eq!((tasks[1].status.clone(), tasks[2].status.clone()), (TaskStatus::Draft, TaskStatus::Draft));

            let starts = captured(&state);
            assert_eq!(starts.len(), 1);
            let start = &starts[0];
            assert_eq!((start.entity_id.as_str(), start.entity_type.as_str()), (tasks[0].id.as_str(), "task"));
            assert_eq!(start.cwd, repo.path());
            assert_eq!(start.plan_only, Some(false));
            assert_eq!(start.agent_type, crate::agent::AgentType::ClaudeCode);
            for needle in ["Task 1", "Do 1", "src/t1.rs", "# Email alerts", "npm test", "No tasks are done yet."] {
                assert!(start.prompt.contains(needle), "missing {needle}");
            }
            assert!(statuses(&state, &tasks[0].id).await.contains(&"coding".to_string()));
        }

        #[tokio::test]
        async fn send_starts_the_branch_from_origin_when_the_base_branch_is_not_local() {
            let repo = TestRepo::new();
            let origin_tip = head(&repo);
            repo.git(&["update-ref", "refs/remotes/origin/release", &origin_tip]);
            repo.write("later.txt", "a later commit on main\n");
            repo.commit("Later");
            let state = chain_state(&repo).await;
            state
                .db
                .call(|conn| {
                    conn.execute("UPDATE repositories SET default_branch = 'release' WHERE id = 'repo-1'", [])?;
                    Ok(())
                })
                .await
                .unwrap();
            let id = seed_spec(&state, sendable(1)).await;

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            let spec = load_spec(&state, &id).await;
            assert_eq!(spec.base_branch.as_deref(), Some("release"));
            assert_eq!(spec.base_commit.as_deref(), Some(origin_tip.as_str()));
            assert_eq!(head(&repo), origin_tip);
            wait_until("T001 to start", || async { !captured(&state).is_empty() }).await;
        }

        #[tokio::test]
        async fn send_with_a_dirty_checkout_is_refused_with_its_files() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let id = seed_spec(&state, sendable(2)).await;
            repo.write("README.md", "# edited\n");
            repo.write("notes/todo.txt", "mine\n");

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "DIRTY_TREE");
            assert_eq!(body["message"], DIRTY);
            let mut files: Vec<&str> = body["details"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| {
                    assert_eq!(d["field"], "files");
                    d["message"].as_str().unwrap()
                })
                .collect();
            files.sort();
            assert_eq!(files, vec!["README.md", "notes/todo.txt"]);
            assert_send_changed_nothing(&state, &repo, &id).await;
        }

        #[tokio::test]
        async fn send_of_a_spec_that_cannot_be_sent_is_a_conflict() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let id = seed_spec(
                &state,
                UpdateSpecInput { stage: Some(SpecStage::Generate), ..sendable(1) },
            )
            .await;

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert!(chain_tasks(&state, &id).await.is_empty());
            assert_eq!(load_spec(&state, &id).await.stage, SpecStage::Generate);
            assert_eq!(current_branch(&repo), "main");
            assert!(captured(&state).is_empty());
        }

        #[tokio::test]
        async fn send_while_another_spec_runs_in_the_checkout_is_refused() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let id = seed_spec(&state, sendable(1)).await;
            seed_spec(
                &state,
                UpdateSpecInput {
                    stage: Some(SpecStage::Sent),
                    status: Some(SpecStatus::Generating),
                    ..Default::default()
                },
            )
            .await;

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "CHAIN_RUNNING");
            assert_eq!(body["message"], "Another spec is running in this repository's checkout.");
            assert_send_changed_nothing(&state, &repo, &id).await;
        }

        #[tokio::test]
        async fn send_refuses_a_branch_name_that_already_exists() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let id = seed_spec(&state, sendable(1)).await;
            let branch = spec_chain_service::spec_branch_name(&load_spec(&state, &id).await);
            repo.git(&["branch", &branch]);

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(
                body["message"],
                format!("Branch {branch} already exists. Rename or delete it, then click Start coding again.")
            );
            assert_send_changed_nothing(&state, &repo, &id).await;
            // The server never deletes a branch.
            assert_eq!(repo.git(&["branch", "--list", &branch]), branch);
        }

        #[tokio::test]
        async fn send_that_cannot_create_its_branch_is_undone() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let id = seed_spec(&state, sendable(2)).await;
            let branch = spec_chain_service::spec_branch_name(&load_spec(&state, &id).await);
            // A branch named `spec` exists, so `spec/<slug>` does not, but git
            // can't create it either (`refs/heads/spec` is a file).
            repo.git(&["branch", "spec"]);
            let before = head(&repo);

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
            // `undo_send` ran: no tasks, the spec back in validate with no
            // send fields, the checkout untouched and no driver.
            assert_send_changed_nothing(&state, &repo, &id).await;
            assert_eq!(head(&repo), before);
            assert_eq!(repo.git(&["branch", "--list", &branch]), "");
            assert_eq!(repo.git(&["branch", "--list", "spec"]), "spec");
            // The undone send can be retried once the name is free.
            assert!(matches!(spec_chain_service::ensure_can_send(&load_spec(&state, &id).await), Ok(())));
        }

        #[tokio::test]
        async fn send_needs_a_local_checkout() {
            // `repo-1` is a remote URL: there is no checkout on this machine.
            let state = migrated_test_state(&unique_data_dir()).await;
            state.agent_service.capture_starts_for_test();
            let id = seed_spec(&state, sendable(1)).await;

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["message"], "The repository has no local checkout");
            assert!(chain_tasks(&state, &id).await.is_empty());
            assert_eq!(load_spec(&state, &id).await.stage, SpecStage::Validate);
        }

        #[tokio::test]
        async fn send_needs_the_specs_project_commands() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let no_commands = SPEC_DOC.replace("## Project commands", "## Commands");
            let id = seed_spec(
                &state,
                UpdateSpecInput { final_spec: Some(Some(no_commands)), ..sendable(1) },
            )
            .await;

            let (status, body) = post_send(&state, &id).await;

            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert!(body["message"].as_str().unwrap().contains("## Project commands"), "{body}");
            assert_send_changed_nothing(&state, &repo, &id).await;
        }

        // ----------------------------------------------------------- driver

        #[tokio::test]
        async fn advance_with_a_dirty_checkout_fails_the_task_and_stops_the_chain() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, base) = sent_chain(&state, &repo, 2).await;
            repo.write("stray.txt", "the user's edit\n");

            routes::spec_chain::advance_chain(&state, &id).await;

            let t1 = load_task(&state, &tasks[0].id).await;
            assert_eq!(t1.status, TaskStatus::Failed);
            let error = t1.error.clone().unwrap_or_default();
            assert!(error.starts_with(DIRTY), "{error}");
            assert!(error.contains("stray.txt"), "{error}");
            assert_eq!(t1.base_commit.as_deref(), Some(base.as_str()));
            assert_eq!(load_task(&state, &tasks[1].id).await.status, TaskStatus::Draft);
            let spec = load_spec(&state, &id).await;
            assert_eq!((spec.stage, spec.status), (SpecStage::Sent, SpecStatus::Failed));
            assert!(captured(&state).is_empty());
            // Nothing was committed, reverted or switched.
            assert_eq!(head(&repo), base);
            assert!(repo.path().join("stray.txt").exists());
            assert_eq!(errors(&state, &t1.id).await, vec![error]);
            assert_eq!(statuses(&state, &t1.id).await.last().map(String::as_str), Some("failed"));
        }

        #[tokio::test]
        async fn advance_records_an_agent_that_cannot_start() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 1).await;
            // An earlier run of the task is still tracked: the start is refused.
            state.agent_service.track_for_test(&tasks[0].id).await;

            routes::spec_chain::advance_chain(&state, &id).await;

            let t1 = load_task(&state, &tasks[0].id).await;
            assert_eq!(t1.status, TaskStatus::Failed);
            assert!(t1.error.as_deref().unwrap_or_default().contains("already running"), "{:?}", t1.error);
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Failed);
            assert!(captured(&state).is_empty());
        }

        #[tokio::test]
        async fn listener_runs_the_next_task_after_a_done_one() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 2).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            assert_eq!(captured(&state).len(), 1);
            let sha1 = commit_task(&state, &repo, &tasks[0]).await;

            run_finished(&state, &tasks[0].id).await;

            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!(t2.status, TaskStatus::Coding);
            assert_eq!(t2.base_commit.as_deref(), Some(sha1.as_str()));
            let starts = captured(&state);
            assert_eq!(starts.len(), 2);
            assert_eq!(starts[1].entity_id, t2.id);
            let done_line = format!("T001 · Task 1 ({})", &sha1[..7]);
            for needle in [done_line.as_str(), "Task 2", "src/t2.rs"] {
                assert!(starts[1].prompt.contains(needle), "missing {needle}");
            }
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Generating);
        }

        #[tokio::test]
        async fn listener_stops_the_chain_after_a_failed_or_canceled_task() {
            for (ended, expected) in [("failed", SpecStatus::Failed), ("canceled", SpecStatus::Cancelled)] {
                let repo = TestRepo::new();
                let state = chain_state(&repo).await;
                let (id, tasks, _) = sent_chain(&state, &repo, 2).await;
                routes::spec_chain::advance_chain(&state, &id).await;
                let t1 = tasks[0].id.clone();
                state
                    .db
                    .call(move |conn| {
                        conn.execute(
                            "UPDATE tasks SET status = ?2, error = 'boom' WHERE id = ?1",
                            rusqlite::params![t1, ended],
                        )?;
                        Ok(())
                    })
                    .await
                    .unwrap();

                run_finished(&state, &tasks[0].id).await;

                let spec = load_spec(&state, &id).await;
                assert_eq!((spec.stage, spec.status), (SpecStage::Sent, expected), "{ended}");
                assert_eq!(load_task(&state, &tasks[1].id).await.status, TaskStatus::Draft, "{ended}");
                assert_eq!(captured(&state).len(), 1, "{ended}");
            }
        }

        #[tokio::test]
        async fn after_the_last_task_the_pr_card_is_created_and_verified() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 1).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            commit_task(&state, &repo, &tasks[0]).await;

            run_finished(&state, &tasks[0].id).await;

            let all = chain_tasks(&state, &id).await;
            assert_eq!(all.len(), 2);
            let card = &all[1];
            assert_eq!(card.kind, TaskKind::SpecPr);
            assert_eq!(card.status, TaskStatus::Coding);
            let spec = load_spec(&state, &id).await;
            assert_eq!(spec.pr_task_id.as_deref(), Some(card.id.as_str()));
            assert_eq!(spec.status, SpecStatus::Generating);
            let starts = captured(&state);
            assert_eq!(starts.len(), 2);
            let start = &starts[1];
            assert_eq!(start.entity_id, card.id);
            assert_eq!(start.cwd, repo.path());
            assert_eq!(start.plan_only, Some(false));
            for needle in ["You are the verification agent", "npm run build", "# Email alerts"] {
                assert!(start.prompt.contains(needle), "missing {needle}");
            }
            assert!(statuses(&state, &card.id).await.contains(&"coding".to_string()));
        }

        #[tokio::test]
        async fn a_verification_that_cannot_start_is_recorded_as_blocked() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 1).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            commit_task(&state, &repo, &tasks[0]).await;
            // The user switched the checkout away from the spec branch.
            repo.git(&["switch", "-q", "main"]);

            run_finished(&state, &tasks[0].id).await;

            let all = chain_tasks(&state, &id).await;
            let card = &all[1];
            assert_eq!(card.kind, TaskKind::SpecPr);
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            let checks = card.verification.clone().expect("verification recorded");
            assert_eq!((checks.result.as_str(), checks.tests.as_str()), ("blocked", "n/a"));
            assert!(checks.notes.contains("main"), "{}", checks.notes);
            assert!(card.changes_data.as_deref().unwrap_or_default().contains("src/t1.rs"));
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Ready);
            assert_eq!(captured(&state).len(), 1);
            // The card goes on: only a warning on its log.
            assert_eq!(errors(&state, &card.id).await, Vec::<String>::new());
            assert!(logs(&state.sse_emitter.get_history(&card.id).await).contains(&checks.notes));
            assert_eq!(
                statuses(&state, &card.id).await.last().map(String::as_str),
                Some("awaiting_review")
            );
        }

        #[tokio::test]
        async fn a_verification_from_a_moved_head_is_recorded_as_blocked() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 1).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            let sha1 = commit_task(&state, &repo, &tasks[0]).await;
            // A commit made by hand on the spec branch after the last task.
            repo.write("hand.txt", "not reviewed by agent-board\n");
            let by_hand = repo.commit("By hand");

            run_finished(&state, &tasks[0].id).await;

            let all = chain_tasks(&state, &id).await;
            let card = &all[1];
            assert_eq!(card.kind, TaskKind::SpecPr);
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            let checks = card.verification.clone().expect("verification recorded");
            assert_eq!((checks.result.as_str(), checks.tests.as_str()), ("blocked", "n/a"));
            assert!(checks.notes.starts_with("The spec branch moved outside agent-board"), "{}", checks.notes);
            assert!(checks.notes.contains(&sha1[..7]) && checks.notes.contains(&by_hand[..7]), "{}", checks.notes);
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Ready);
            // No verification run started, and the hand commit stays.
            assert_eq!(captured(&state).len(), 1);
            assert_eq!(head(&repo), by_hand);
            assert!(logs(&state.sse_emitter.get_history(&card.id).await).contains(&checks.notes));
        }

        #[tokio::test]
        async fn listener_fails_a_spec_task_left_coding_without_an_agent() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 2).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            let t1 = tasks[0].id.clone();

            // While its agent still runs, a coding task is left alone.
            run_finished(&state, &t1).await;
            assert_eq!(load_task(&state, &t1).await.status, TaskStatus::Coding);
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Generating);

            // The run ended but its outcome was never recorded.
            state.agent_service.untrack_for_test(&t1).await;
            run_finished(&state, &t1).await;

            let task = load_task(&state, &t1).await;
            assert_eq!(task.status, TaskStatus::Failed);
            let error = task.error.clone().unwrap_or_default();
            assert!(error.contains("could not be recorded"), "{error}");
            let spec = load_spec(&state, &id).await;
            assert_eq!((spec.stage, spec.status), (SpecStage::Sent, SpecStatus::Failed));
            assert_eq!(load_task(&state, &tasks[1].id).await.status, TaskStatus::Draft);
            assert_eq!(captured(&state).len(), 1);
            assert_eq!(errors(&state, &t1).await, vec![error]);
            assert_eq!(statuses(&state, &t1).await.last().map(String::as_str), Some("failed"));
        }

        #[tokio::test]
        async fn a_marked_task_that_left_coding_before_its_start_is_not_started() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, base) = sent_chain(&state, &repo, 2).await;
            let t1 = tasks[0].id.clone();
            let running = state
                .db
                .call(move |conn| spec_chain_service::begin_task_run(conn, &t1, &base, None))
                .await
                .unwrap();
            // Before its agent starts, a late run-finished notification of the
            // task's previous run fails it and stops the chain.
            let late = "The run ended, but its result could not be recorded. Retry to run it again.";
            let (t1, spec_id) = (tasks[0].id.clone(), id.clone());
            state
                .db
                .call(move |conn| {
                    spec_chain_service::record_task_failed(conn, &t1, late)?;
                    spec_chain_service::stop_chain(conn, &spec_id, SpecStatus::Failed)
                })
                .await
                .unwrap();
            let chain = routes::spec_chain::load_chain(&state, &id).await.unwrap();

            routes::spec_chain::start_marked_task(&state, &chain, &running).await;

            assert!(captured(&state).is_empty());
            let t1 = load_task(&state, &tasks[0].id).await;
            assert_eq!((t1.status, t1.error.as_deref()), (TaskStatus::Failed, Some(late)));
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Failed);
            assert!(errors(&state, &t1.id).await.is_empty());
        }

        #[tokio::test]
        async fn a_second_verification_start_leaves_the_running_one_alone() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 1).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            commit_task(&state, &repo, &tasks[0]).await;
            run_finished(&state, &tasks[0].id).await;
            let card = chain_tasks(&state, &id).await.pop().unwrap();
            assert_eq!((card.kind, card.status.clone()), (TaskKind::SpecPr, TaskStatus::Coding));
            let before = snapshot(&state, &repo, &id).await;
            assert_eq!(before.status, SpecStatus::Generating);
            let chain = routes::spec_chain::load_chain(&state, &id).await.unwrap();

            // A late second step finds the PR card made.
            routes::spec_chain::start_verification(&state, &chain, None).await;

            // The first verification still runs and owns the chain.
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(load_task(&state, &card.id).await.error, None);
            assert!(state.agent_service.is_running(&card.id).await);
        }

        // ------------------------------------------------- retry and cancel

        /// `method path` against a router over `state`.
        async fn call(
            state: &AppState,
            method: Method,
            path: &str,
            body: Option<serde_json::Value>,
        ) -> (StatusCode, serde_json::Value) {
            send(&build_router(state.clone(), None), method, path, body).await
        }

        async fn post_resume(state: &AppState, id: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
            call(state, Method::POST, &format!("/api/specs/{id}/resume"), Some(body)).await
        }

        /// The data changes received so far, as `(entity, action, id)`.
        fn drain(changes: &mut tokio::sync::broadcast::Receiver<crate::utils::DataChangeEvent>) -> Vec<(String, String, String)> {
            let mut seen = Vec::new();
            while let Ok(c) = changes.try_recv() {
                seen.push((c.entity, c.action, c.id.unwrap_or_default()));
            }
            seen
        }

        /// Stops the chain as `failed`, as a restart does when no task runs.
        async fn stop_failed(state: &AppState, id: &str) {
            let id = id.to_string();
            state
                .db
                .call(move |conn| spec_chain_service::stop_chain(conn, &id, SpecStatus::Failed))
                .await
                .unwrap();
        }

        /// A chain of `n` tasks whose T001 is committed and whose T002 run
        /// ended `ended` (`failed` or `canceled`), so the listener stopped the
        /// spec (`failed` or `cancelled`). The checkout is clean on the spec
        /// branch at T001's commit. Returns the spec id, its tasks and T001's
        /// commit.
        async fn stopped_at_t002(
            state: &AppState,
            repo: &TestRepo,
            n: usize,
            ended: TaskStatus,
        ) -> (String, Vec<Task>, String) {
            let (id, tasks, _) = sent_chain(state, repo, n).await;
            routes::spec_chain::advance_chain(state, &id).await;
            let sha1 = commit_task(state, repo, &tasks[0]).await;
            run_finished(state, &tasks[0].id).await;
            assert_eq!(load_task(state, &tasks[1].id).await.status, TaskStatus::Coding);
            // T002's run ends as its completion handler records it.
            let (t2, status) = (tasks[1].id.clone(), ended.as_str());
            let changed = state
                .db
                .call(move |conn| {
                    Ok(conn.execute(
                        "UPDATE tasks SET status = ?2 WHERE id = ?1 AND status = 'coding'",
                        rusqlite::params![t2, status],
                    )?)
                })
                .await
                .unwrap();
            assert_eq!(changed, 1);
            state.agent_service.untrack_for_test(&tasks[1].id).await;
            run_finished(state, &tasks[1].id).await;
            let spec = load_spec(state, &id).await;
            assert!(matches!(spec.status, SpecStatus::Failed | SpecStatus::Cancelled), "{}", spec.status);
            (id, tasks, sha1)
        }

        /// [`stopped_at_t002`] with T002 `failed`: the spec is `failed`.
        async fn failed_at_t002(state: &AppState, repo: &TestRepo, n: usize) -> (String, Vec<Task>, String) {
            stopped_at_t002(state, repo, n, TaskStatus::Failed).await
        }

        /// A one-task chain whose T001 is committed, stopped `failed` before
        /// its verification (as a restart leaves it): the next step is
        /// Verify. Returns the spec id and T001's commit.
        async fn done_but_stopped(state: &AppState, repo: &TestRepo) -> (String, String) {
            let (id, tasks, _) = sent_chain(state, repo, 1).await;
            routes::spec_chain::advance_chain(state, &id).await;
            let sha1 = commit_task(state, repo, &tasks[0]).await;
            stop_failed(state, &id).await;
            (id, sha1)
        }

        /// What a refused request must leave as it was.
        #[derive(Debug, PartialEq)]
        struct Snapshot {
            stage: SpecStage,
            status: SpecStatus,
            /// `(id, status, run_note)` of each chain task.
            tasks: Vec<(String, TaskStatus, Option<String>)>,
            branch: String,
            head: String,
            /// `git status --porcelain`.
            changes: String,
            starts: usize,
        }

        async fn snapshot(state: &AppState, repo: &TestRepo, id: &str) -> Snapshot {
            let spec = load_spec(state, id).await;
            Snapshot {
                stage: spec.stage,
                status: spec.status,
                tasks: chain_tasks(state, id)
                    .await
                    .into_iter()
                    .map(|t| (t.id, t.status, t.run_note))
                    .collect(),
                branch: current_branch(repo),
                head: head(repo),
                changes: repo.git(&["status", "--porcelain"]),
                starts: captured(state).len(),
            }
        }

        #[tokio::test]
        async fn resume_after_a_failed_task_runs_it_again_with_the_note() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha1) = failed_at_t002(&state, &repo, 3).await;
            let mut changes = state.data_emitter.subscribe();

            let (status, body) =
                post_resume(&state, &id, json!({ "note": "  Reuse the existing mailer.  " })).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["id"], id.as_str());
            assert_eq!((body["stage"].as_str(), body["status"].as_str()), (Some("sent"), Some("generating")));
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!(t2.status, TaskStatus::Coding);
            assert_eq!(t2.run_note.as_deref(), Some("Reuse the existing mailer."));
            assert_eq!(t2.base_commit.as_deref(), Some(sha1.as_str()));
            assert_eq!(t2.error, None);
            assert_eq!(load_task(&state, &tasks[0].id).await.status, TaskStatus::Done);
            assert_eq!(load_task(&state, &tasks[2].id).await.status, TaskStatus::Draft);
            let starts = captured(&state);
            assert_eq!(starts.len(), 3);
            assert_eq!(starts[2].entity_id, t2.id);
            assert_eq!(starts[2].cwd, repo.path());
            assert!(starts[2].prompt.contains("Reuse the existing mailer."), "{}", starts[2].prompt);
            assert_eq!(statuses(&state, &t2.id).await.last().map(String::as_str), Some("coding"));
            let seen = drain(&mut changes);
            assert!(seen.contains(&("spec".into(), "updated".into(), id.clone())), "{seen:?}");
            assert!(seen.contains(&("task".into(), "updated".into(), t2.id.clone())), "{seen:?}");
        }

        #[tokio::test]
        async fn resume_of_a_chain_stopped_before_t001_began_starts_t001() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, base) = sent_chain(&state, &repo, 2).await;
            stop_failed(&state, &id).await;

            let (status, body) = post_resume(&state, &id, json!({})).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            let t1 = load_task(&state, &tasks[0].id).await;
            assert_eq!(t1.status, TaskStatus::Coding);
            assert_eq!(t1.base_commit.as_deref(), Some(base.as_str()));
            assert_eq!(load_task(&state, &tasks[1].id).await.status, TaskStatus::Draft);
            let starts = captured(&state);
            assert_eq!(starts.len(), 1);
            assert_eq!(starts[0].entity_id, t1.id);
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Generating);
        }

        #[tokio::test]
        async fn resume_with_a_dirty_checkout_is_refused_and_changes_nothing() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, _) = failed_at_t002(&state, &repo, 2).await;
            repo.write("src/t2.rs", "half done\n");
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) = post_resume(&state, &id, json!({ "note": "again" })).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "DIRTY_TREE");
            assert_eq!(body["message"], DIRTY);
            assert_eq!(body["details"], json!([{ "field": "files", "message": "src/t2.rs" }]));
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(before.status, SpecStatus::Failed);
        }

        #[tokio::test]
        async fn resume_keeping_changes_runs_on_a_dirty_checkout() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha1) = failed_at_t002(&state, &repo, 2).await;
            repo.write("src/t2.rs", "half done\n");

            let (status, body) = post_resume(&state, &id, json!({ "keep_changes": true })).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["status"], "generating");
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!(t2.status, TaskStatus::Coding);
            assert_eq!(t2.run_note, None);
            let starts = captured(&state);
            assert_eq!(starts.len(), 3);
            assert_eq!(starts[2].entity_id, t2.id);
            // The previous run's changes stay, uncommitted.
            assert_eq!(head(&repo), sha1);
            assert_eq!(std::fs::read_to_string(repo.path().join("src/t2.rs")).unwrap(), "half done\n");
        }

        #[tokio::test]
        async fn resume_keeping_changes_still_needs_the_spec_branch() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, _) = failed_at_t002(&state, &repo, 2).await;
            repo.git(&["switch", "-q", "main"]);
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) = post_resume(&state, &id, json!({ "keep_changes": true })).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "WRONG_BRANCH");
            assert_eq!(snapshot(&state, &repo, &id).await, before);
        }

        #[tokio::test]
        async fn resume_of_a_canceled_task_with_no_body_runs_it_again() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha1) = stopped_at_t002(&state, &repo, 2, TaskStatus::Canceled).await;
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Cancelled);

            // No body and no content type at all.
            let (status, body) =
                call(&state, Method::POST, &format!("/api/specs/{id}/resume"), None).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["status"], "generating");
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!(t2.status, TaskStatus::Coding);
            assert_eq!(t2.run_note, None);
            assert_eq!(t2.base_commit.as_deref(), Some(sha1.as_str()));
            let starts = captured(&state);
            assert_eq!(starts.len(), 3);
            assert_eq!(starts[2].entity_id, t2.id);
        }

        #[tokio::test]
        async fn resume_at_the_verification_with_a_dirty_checkout_is_refused() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _) = done_but_stopped(&state, &repo).await;
            repo.write("notes.txt", "the user's work\n");
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) = post_resume(&state, &id, json!({})).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "DIRTY_TREE");
            assert_eq!(body["details"], json!([{ "field": "files", "message": "notes.txt" }]));
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            // No PR card was created and no verification started.
            assert_eq!(before.tasks.len(), 1);
            assert_eq!(load_spec(&state, &id).await.pr_task_id, None);
        }

        #[tokio::test]
        async fn resume_at_the_verification_off_the_spec_branch_is_refused() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _) = done_but_stopped(&state, &repo).await;
            repo.git(&["switch", "-q", "main"]);
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) = post_resume(&state, &id, json!({ "keep_changes": true })).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "WRONG_BRANCH");
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(before.tasks.len(), 1);
            assert_eq!(load_spec(&state, &id).await.pr_task_id, None);
        }

        #[tokio::test]
        async fn resume_with_every_task_done_creates_the_pr_card() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            // The server stopped after T001's commit, before the verification.
            let (id, _) = done_but_stopped(&state, &repo).await;

            let (status, body) = post_resume(&state, &id, json!({})).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["status"], "generating");
            let all = chain_tasks(&state, &id).await;
            assert_eq!(all.len(), 2);
            let card = &all[1];
            assert_eq!(card.kind, TaskKind::SpecPr);
            assert_eq!(card.status, TaskStatus::Coding);
            assert_eq!(load_spec(&state, &id).await.pr_task_id.as_deref(), Some(card.id.as_str()));
            let starts = captured(&state);
            assert_eq!(starts.len(), 2);
            assert_eq!(starts[1].entity_id, card.id);
            assert!(starts[1].prompt.contains("You are the verification agent"));
        }

        // ----------------------------- a commit the server did not record

        /// What the server commits for a chain run, on the spec branch at
        /// `head`: everything in the checkout, as Agent Board. Returns the sha.
        async fn server_commit(repo: &TestRepo, head: &str, message: &str) -> String {
            checkout_git::commit_all(repo.path(), &current_branch(repo), head, message)
                .await
                .unwrap()
        }

        fn logs(history: &[SSEEvent]) -> Vec<String> {
            events(history, SSEEventType::Log, "message")
        }

        fn recovered(sha: &str) -> String {
            format!("Recovered commit {}, made just before the server stopped.", &sha[..7])
        }

        /// [`failed_at_t002`], where T002's work was committed before the
        /// server stopped, so a restart failed it. Returns the spec id, its
        /// tasks and T002's unrecorded commit.
        async fn stopped_after_t002s_commit(
            state: &AppState,
            repo: &TestRepo,
            n: usize,
        ) -> (String, Vec<Task>, String) {
            let (id, tasks, sha1) = failed_at_t002(state, repo, n).await;
            let t2 = tasks[1].id.clone();
            state
                .db
                .call(move |conn| {
                    conn.execute(
                        "UPDATE tasks SET error = ?2 WHERE id = ?1",
                        [t2.as_str(), spec_chain_service::RESTART_NOTE],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
            repo.write("src/t2.rs", "done\n");
            repo.write("extra.txt", "not in the task's touches\n");
            let sha2 = server_commit(repo, &sha1, "T002 · Task 2").await;
            (id, tasks, sha2)
        }

        #[tokio::test]
        async fn resume_records_an_unrecorded_commit_and_runs_the_next_task() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha2) = stopped_after_t002s_commit(&state, &repo, 3).await;
            let starts = captured(&state).len();
            let mut changes = state.data_emitter.subscribe();

            let (status, body) = post_resume(&state, &id, json!({ "note": "Try the other mailer" })).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["status"], "generating");
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!((t2.status, t2.error), (TaskStatus::Done, None));
            assert_eq!(t2.commit_sha.as_deref(), Some(sha2.as_str()));
            assert_eq!(t2.extra_files, vec!["extra.txt"]);
            let stored: serde_json::Value = serde_json::from_str(t2.changes_data.as_deref().unwrap()).unwrap();
            let paths: Vec<&str> = stored["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
            assert_eq!(paths, vec!["extra.txt", "src/t2.rs"], "only T002's own changes");
            assert!(logs(&state.sse_emitter.get_history(&t2.id).await).contains(&recovered(&sha2)));
            assert_eq!(statuses(&state, &t2.id).await.last().map(String::as_str), Some("done"));
            let seen = drain(&mut changes);
            assert!(seen.contains(&("task".into(), "updated".into(), t2.id.clone())), "{seen:?}");

            // T003 runs from the recovered commit. The note was for T002.
            let t3 = load_task(&state, &tasks[2].id).await;
            assert_eq!(t3.status, TaskStatus::Coding);
            assert_eq!(t3.base_commit.as_deref(), Some(sha2.as_str()));
            assert_eq!(t3.run_note, None);
            let all = captured(&state);
            assert_eq!(all.len(), starts + 1);
            assert_eq!(all[starts].entity_id, t3.id);
            assert!(all[starts].prompt.contains(&sha2[..7]), "T002 is listed as done");
            assert!(!all[starts].prompt.contains("Try the other mailer"));
            assert_eq!(head(&repo), sha2);
        }

        #[tokio::test]
        async fn resume_after_the_last_tasks_unrecorded_commit_starts_the_verification() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha2) = stopped_after_t002s_commit(&state, &repo, 2).await;

            let (status, body) = post_resume(&state, &id, json!({})).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!((t2.status, t2.commit_sha.as_deref()), (TaskStatus::Done, Some(sha2.as_str())));
            let card = chain_tasks(&state, &id).await.pop().unwrap();
            assert_eq!((card.kind, card.status), (TaskKind::SpecPr, TaskStatus::Coding));
            let start = captured(&state).pop().unwrap();
            assert_eq!(start.entity_id, card.id);
            assert!(start.prompt.contains("You are the verification agent"));
        }

        #[tokio::test]
        async fn a_recovered_commit_stays_recorded_when_the_resume_is_refused() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha2) = stopped_after_t002s_commit(&state, &repo, 3).await;
            repo.write("mine.txt", "the user's work\n");
            let starts = captured(&state).len();

            let (status, body) = post_resume(&state, &id, json!({})).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "DIRTY_TREE");
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!((t2.status, t2.commit_sha.as_deref()), (TaskStatus::Done, Some(sha2.as_str())));
            assert_eq!(load_task(&state, &tasks[2].id).await.status, TaskStatus::Draft);
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Failed);
            assert_eq!(captured(&state).len(), starts);

            // The next resume goes on from there.
            std::fs::remove_file(repo.path().join("mine.txt")).unwrap();
            let (status, body) = post_resume(&state, &id, json!({ "note": "Go on" })).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let t3 = load_task(&state, &tasks[2].id).await;
            assert_eq!((t3.status, t3.run_note.as_deref()), (TaskStatus::Coding, Some("Go on")));
            assert_eq!(t3.base_commit.as_deref(), Some(sha2.as_str()));
        }

        #[tokio::test]
        async fn resume_never_records_a_commit_the_server_did_not_make_for_the_task() {
            for case in ["by the user", "another message", "a user commit on top", "twice"] {
                let repo = TestRepo::new();
                let state = chain_state(&repo).await;
                let (id, tasks, sha1) = failed_at_t002(&state, &repo, 3).await;
                repo.write("src/t2.rs", "done\n");
                match case {
                    "by the user" => {
                        repo.commit("T002 · Task 2");
                    }
                    "another message" => {
                        server_commit(&repo, &sha1, "T003 · Task 3").await;
                    }
                    "a user commit on top" => {
                        server_commit(&repo, &sha1, "T002 · Task 2").await;
                        repo.commit("Mine");
                    }
                    _ => {
                        let first = server_commit(&repo, &sha1, "T002 · Task 2").await;
                        server_commit(&repo, &first, "T002 · Task 2").await;
                    }
                }

                let (status, body) = post_resume(&state, &id, json!({})).await;

                assert_eq!(status, StatusCode::OK, "{case}: {body}");
                // The commit is taken in as the user's: T002 runs again after it.
                let t2 = load_task(&state, &tasks[1].id).await;
                assert_eq!((t2.status, t2.commit_sha), (TaskStatus::Coding, None), "{case}");
                assert_eq!(t2.base_commit, Some(head(&repo)), "{case}");
            }
        }

        /// A checkout whose own config has the identity agent-board gives a
        /// repository: the agent's and the user's commits look like the board's.
        #[tokio::test]
        async fn resume_never_records_a_commit_made_with_the_boards_identity_by_others() {
            for case in ["the agent's own", "amended by the user"] {
                let repo = TestRepo::new();
                repo.append_config("[user]\n\tname = Agent Board\n\temail = agent@agent-board.local\n");
                let state = chain_state(&repo).await;
                let (id, tasks, sha1) = failed_at_t002(&state, &repo, 3).await;
                repo.write("src/t2.rs", "done\n");
                if case == "the agent's own" {
                    repo.git(&["add", "-A"]);
                    repo.git(&["commit", "-q", "-m", "T002 · Task 2"]);
                } else {
                    server_commit(&repo, &sha1, "T002 · Task 2").await;
                    repo.git(&["commit", "-q", "--amend", "--no-edit"]);
                }

                let (status, body) = post_resume(&state, &id, json!({})).await;

                assert_eq!(status, StatusCode::OK, "{case}: {body}");
                // The commit is taken in as the user's: T002 runs again after it.
                let t2 = load_task(&state, &tasks[1].id).await;
                assert_eq!((t2.status, t2.commit_sha), (TaskStatus::Coding, None), "{case}");
                assert_eq!(t2.base_commit, Some(head(&repo)), "{case}");
            }
        }

        #[tokio::test]
        async fn resume_recovers_a_task_once_the_users_commit_on_top_is_moved_away() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha2) = stopped_after_t002s_commit(&state, &repo, 3).await;
            repo.write("mine.txt", "the user's work\n");
            repo.commit("Mine");

            // The user moves the commit to a branch of their own.
            repo.git(&["branch", "mine"]);
            repo.git(&["reset", "-q", "--hard", &sha2]);

            let (status, body) = post_resume(&state, &id, json!({})).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!((t2.status, t2.commit_sha.as_deref()), (TaskStatus::Done, Some(sha2.as_str())));
            assert_eq!(load_task(&state, &tasks[2].id).await.status, TaskStatus::Coding);
        }

        /// The recovered commit holds the run's work, so what is uncommitted is
        /// not what the user agreed to keep.
        #[tokio::test]
        async fn resume_keeping_changes_does_not_keep_them_after_a_recovery() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha2) = stopped_after_t002s_commit(&state, &repo, 3).await;
            repo.write("mine.txt", "the user's work\n");
            let starts = captured(&state).len();

            let (status, body) = post_resume(&state, &id, json!({ "keep_changes": true })).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "DIRTY_TREE");
            assert_eq!(body["details"][0]["message"], "mine.txt");
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!((t2.status, t2.commit_sha.as_deref()), (TaskStatus::Done, Some(sha2.as_str())));
            assert_eq!(load_task(&state, &tasks[2].id).await.status, TaskStatus::Draft);
            assert_eq!(captured(&state).len(), starts);
        }

        #[tokio::test]
        async fn resume_never_recovers_a_canceled_task() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha1) = stopped_at_t002(&state, &repo, 3, TaskStatus::Canceled).await;
            repo.write("src/t2.rs", "done\n");
            let sha = server_commit(&repo, &sha1, "T002 · Task 2").await;

            let (status, body) = post_resume(&state, &id, json!({})).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            // It runs again, after that commit.
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!((t2.status, t2.commit_sha), (TaskStatus::Coding, None));
            assert_eq!(t2.base_commit, Some(sha));
        }

        #[tokio::test]
        async fn resume_while_another_chain_runs_in_the_checkout_is_refused() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, _) = failed_at_t002(&state, &repo, 2).await;
            seed_spec(
                &state,
                UpdateSpecInput {
                    stage: Some(SpecStage::Sent),
                    status: Some(SpecStatus::Generating),
                    ..Default::default()
                },
            )
            .await;
            // The running chain's work is not reported as the user's changes.
            repo.write("other.txt", "the other chain's work\n");
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) = post_resume(&state, &id, json!({})).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "CHAIN_RUNNING");
            assert_eq!(snapshot(&state, &repo, &id).await, before);
        }

        #[tokio::test]
        async fn resume_of_a_chain_whose_next_task_cannot_run_stops_it_failed() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = failed_at_t002(&state, &repo, 2).await;
            // T002 is in a status the chain never runs a task from.
            let t2 = tasks[1].id.clone();
            state
                .db
                .call(move |conn| {
                    conn.execute("UPDATE tasks SET status = 'awaiting_review' WHERE id = ?1", [&t2])?;
                    Ok(())
                })
                .await
                .unwrap();
            let starts = captured(&state).len();
            let mut changes = state.data_emitter.subscribe();

            let (status, body) = post_resume(&state, &id, json!({})).await;

            // The chain was claimed, then stopped: not left generating.
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["status"], "failed");
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Failed);
            let reason = "Task T002 is not in a state the chain can run (status: awaiting_review).";
            let t2 = load_task(&state, &tasks[1].id).await;
            assert_eq!((t2.status.clone(), t2.error.as_deref()), (TaskStatus::AwaitingReview, Some(reason)));
            assert_eq!(errors(&state, &t2.id).await, vec![reason.to_string()]);
            assert_eq!(captured(&state).len(), starts, "no agent started");
            let seen = drain(&mut changes);
            assert!(seen.contains(&("spec".into(), "updated".into(), id.clone())), "{seen:?}");
            assert!(seen.contains(&("task".into(), "updated".into(), t2.id.clone())), "{seen:?}");
        }

        #[tokio::test]
        async fn resume_needs_a_stopped_chain_with_a_step_to_run() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, _) = sent_chain(&state, &repo, 1).await;

            // Still running.
            let before = snapshot(&state, &repo, &id).await;
            let (status, body) = post_resume(&state, &id, json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["message"], "Only a stopped chain can be retried.");
            assert_eq!(snapshot(&state, &repo, &id).await, before);

            // Stopped, but its PR card exists: nothing to run, so the chain is
            // not claimed.
            let spec_id = id.clone();
            state
                .db
                .call(move |conn| {
                    conn.execute(
                        "UPDATE tasks SET status = 'done', commit_sha = 'abc1234' WHERE spec_id = ?1",
                        [&spec_id],
                    )?;
                    spec_chain_service::create_pr_task(conn, &spec_id, None, None)?;
                    spec_chain_service::stop_chain(conn, &spec_id, SpecStatus::Failed)
                })
                .await
                .unwrap();
            let before = snapshot(&state, &repo, &id).await;
            let (status, body) = post_resume(&state, &id, json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["message"], "The spec's PR card exists: continue from the card.");
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(before.status, SpecStatus::Failed);
        }

        #[tokio::test]
        async fn cancel_chain_cancels_the_unfinished_tasks_and_closes_the_spec() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha1) = failed_at_t002(&state, &repo, 3).await;
            let branch = current_branch(&repo);
            let mut changes = state.data_emitter.subscribe();

            let (status, body) =
                call(&state, Method::POST, &format!("/api/specs/{id}/cancel-chain"), None).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["id"], id.as_str());
            assert_eq!((body["stage"].as_str(), body["status"].as_str()), (Some("closed"), Some("cancelled")));
            let now: Vec<TaskStatus> = chain_tasks(&state, &id).await.into_iter().map(|t| t.status).collect();
            assert_eq!(now, vec![TaskStatus::Done, TaskStatus::Canceled, TaskStatus::Canceled]);
            let seen = drain(&mut changes);
            assert!(seen.contains(&("spec".into(), "updated".into(), id.clone())), "{seen:?}");
            for task in &tasks[1..] {
                assert!(seen.contains(&("task".into(), "updated".into(), task.id.clone())), "{seen:?}");
                assert_eq!(statuses(&state, &task.id).await.last().map(String::as_str), Some("canceled"));
            }
            assert!(!seen.iter().any(|(_, _, changed)| changed == &tasks[0].id), "{seen:?}");
            // No agent and no git: the checkout stays as it was.
            assert_eq!(captured(&state).len(), 2);
            assert_eq!((current_branch(&repo), head(&repo)), (branch, sha1));
        }

        #[tokio::test]
        async fn cancel_chain_is_refused_while_the_chain_runs() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, _) = sent_chain(&state, &repo, 2).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) =
                call(&state, Method::POST, &format!("/api/specs/{id}/cancel-chain"), None).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!((before.stage, before.status), (SpecStage::Sent, SpecStatus::Generating));
        }

        #[tokio::test]
        async fn tasks_are_listed_by_spec_in_chain_order() {
            let state = migrated_test_state(&unique_data_dir()).await;
            let id = seed_spec(&state, sendable(3)).await;
            let other = seed_spec(&state, sendable(1)).await;
            let (spec_id, other_id) = (id.clone(), other.clone());
            let expected = state
                .db
                .call(move |conn| {
                    let plan = |branch: &str| SendPlan {
                        branch_name: branch.into(),
                        base_branch: "main".into(),
                        base_commit: "base000".into(),
                    };
                    let tasks = spec_chain_service::begin_send(conn, &spec_id, &plan("spec/a"))?;
                    let card = spec_chain_service::create_pr_task(conn, &spec_id, None, None)?;
                    spec_chain_service::stop_chain(conn, &spec_id, SpecStatus::Failed)?;
                    spec_chain_service::begin_send(conn, &other_id, &plan("spec/b"))?;
                    conn.execute(
                        "INSERT INTO tasks (id, title, description, repo_url, repository_id) \
                         VALUES ('standard-1', 't', 'd', 'u', 'repo-1')",
                        [],
                    )?;
                    let mut ids: Vec<String> = tasks.into_iter().map(|t| t.id).collect();
                    ids.push(card.id);
                    Ok(ids)
                })
                .await
                .unwrap();

            let (status, body) =
                call(&state, Method::GET, &format!("/api/tasks?spec_id={id}"), None).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            let listed: Vec<&str> =
                body.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
            assert_eq!(listed, expected.iter().map(String::as_str).collect::<Vec<_>>());
            // Without the filter every task is listed.
            let (_, all) = call(&state, Method::GET, "/api/tasks", None).await;
            assert_eq!(all.as_array().unwrap().len(), 6);
        }

        // ------------------------------------------------------- spec guards

        #[tokio::test]
        async fn cancel_of_a_sent_or_closed_spec_that_does_not_run_is_refused() {
            let state = migrated_test_state(&unique_data_dir()).await;
            let nothing_runs = "No agent is running for this spec.";
            let closed = "The spec is closed: no agent runs for it.";
            for (stage, status, message) in [
                (SpecStage::Sent, SpecStatus::Ready, nothing_runs),
                (SpecStage::Sent, SpecStatus::Failed, nothing_runs),
                (SpecStage::Sent, SpecStatus::Cancelled, nothing_runs),
                (SpecStage::Closed, SpecStatus::Ready, closed),
                (SpecStage::Closed, SpecStatus::Cancelled, closed),
            ] {
                let id = seed_spec(
                    &state,
                    UpdateSpecInput { stage: Some(stage), status: Some(status.clone()), ..Default::default() },
                )
                .await;

                let (code, body) = call(&state, Method::POST, &format!("/api/specs/{id}/cancel"), None).await;

                assert_eq!(code, StatusCode::CONFLICT, "{stage} {status}: {body}");
                assert_eq!(body["message"], message, "{stage} {status}");
                let spec = load_spec(&state, &id).await;
                assert_eq!((spec.stage, spec.status), (stage, status));
            }
        }

        #[tokio::test]
        async fn a_sent_or_closed_spec_takes_only_title_edits() {
            let state = migrated_test_state(&unique_data_dir()).await;
            for stage in [SpecStage::Sent, SpecStage::Closed] {
                let id = seed_spec(
                    &state,
                    UpdateSpecInput {
                        stage: Some(stage),
                        status: Some(SpecStatus::Failed),
                        final_spec: Some(Some("# Sent".into())),
                        ..Default::default()
                    },
                )
                .await;
                let path = format!("/api/specs/{id}");

                // Every field a body can set, other than the title.
                for edit in [
                    json!({ "final_spec": "# Changed" }),
                    json!({ "agent_type": "codex" }),
                    json!({ "agent_model": null }),
                    json!({ "agent_effort": "high" }),
                    json!({ "task_id": "task-9" }),
                    json!({ "approved_at": "2026-12-11T00:00:00Z" }),
                    json!({ "title": "Renamed", "agent_type": null }),
                ] {
                    let (code, body) = call(&state, Method::PATCH, &path, Some(edit.clone())).await;
                    assert_eq!(code, StatusCode::CONFLICT, "{stage} {edit}: {body}");
                }
                let spec = load_spec(&state, &id).await;
                assert_eq!(spec.final_spec.as_deref(), Some("# Sent"));
                assert_ne!(spec.title, "Renamed");

                let (code, body) = call(&state, Method::PATCH, &path, Some(json!({ "title": "Renamed" }))).await;
                assert_eq!(code, StatusCode::OK, "{stage}: {body}");
                let spec = load_spec(&state, &id).await;
                assert_eq!((spec.title.as_str(), spec.final_spec.as_deref()), ("Renamed", Some("# Sent")));
            }
        }

        #[tokio::test]
        async fn delete_of_a_running_chain_is_refused() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, _) = sent_chain(&state, &repo, 2).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) = call(&state, Method::DELETE, &format!("/api/specs/{id}"), None).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(snapshot(&state, &repo, &id).await, before);
        }

        #[tokio::test]
        async fn delete_of_a_stopped_chain_deletes_its_tasks_and_runs_no_git() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, sha1) = failed_at_t002(&state, &repo, 3).await;
            // A task created from the spec outside its chain only loses its link.
            let spec_id = id.clone();
            state
                .db
                .call(move |conn| {
                    conn.execute(
                        "INSERT INTO tasks (id, title, description, repo_url, repository_id, spec_id) \
                         VALUES ('linked-1', 't', 'd', 'u', 'repo-1', ?1)",
                        [&spec_id],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
            repo.write("src/t2.rs", "half done\n");
            let branch = current_branch(&repo);
            let mut changes = state.data_emitter.subscribe();

            let (status, body) = call(&state, Method::DELETE, &format!("/api/specs/{id}"), None).await;

            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
            let seen = drain(&mut changes);
            for task in &tasks {
                let task_id = task.id.clone();
                let gone = state
                    .db
                    .call(move |conn| {
                        Ok(matches!(
                            task_service::get_task_by_id(conn, &task_id),
                            Err(crate::error::AppError::NotFound(_))
                        ))
                    })
                    .await
                    .unwrap();
                assert!(gone, "{} still exists", task.id);
                assert!(seen.contains(&("task".into(), "deleted".into(), task.id.clone())), "{seen:?}");
            }
            assert_eq!(load_task(&state, "linked-1").await.spec_id, None);
            assert!(seen.contains(&("task".into(), "updated".into(), "linked-1".into())), "{seen:?}");
            assert!(seen.contains(&("spec".into(), "deleted".into(), id.clone())), "{seen:?}");
            // No git command ran: the checkout, its branch and the user's
            // changes stay.
            assert_eq!((current_branch(&repo), head(&repo)), (branch, sha1));
            assert_eq!(std::fs::read_to_string(repo.path().join("src/t2.rs")).unwrap(), "half done\n");
        }

        // ------------------------------------- repository and data deletes

        /// The number of repositories and of chain rows (spec tasks and PR
        /// cards) in the database.
        async fn repos_and_chain_rows(state: &AppState) -> (i64, i64) {
            state
                .db
                .call(|conn| {
                    let repos = conn.query_row("SELECT COUNT(*) FROM repositories", [], |r| r.get(0))?;
                    let rows = conn.query_row(
                        "SELECT COUNT(*) FROM tasks WHERE kind IN ('spec_task', 'spec_pr')",
                        [],
                        |r| r.get(0),
                    )?;
                    Ok((repos, rows))
                })
                .await
                .unwrap()
        }

        #[tokio::test]
        async fn delete_repo_and_data_resets_are_refused_while_a_chain_runs() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, _) = sent_chain(&state, &repo, 2).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            // The running agent's work in progress.
            repo.write("src/t1.rs", "half done\n");
            let before = snapshot(&state, &repo, &id).await;
            let counts = repos_and_chain_rows(&state).await;

            let (status, body) = call(&state, Method::DELETE, "/api/repos/repo-1", None).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["message"], spec_service::CHAIN_RUNNING_DELETE);

            let reset = Some(json!({ "confirmation": "DELETE" }));
            for (method, path, body) in [
                (Method::DELETE, "/api/data", reset),
                (Method::POST, "/api/data/import", Some(json!({ "tasks": [], "repositories": [] }))),
            ] {
                let (status, body) = call(&state, method.clone(), path, body).await;
                assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {body}");
                assert_eq!(body["message"], spec_service::CHAIN_RUNNING_DATA, "{method} {path}");
            }

            // Nothing changed: rows, the agent, the checkout and its changes.
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(repos_and_chain_rows(&state).await, counts);
            assert!(state.agent_service.is_running(&before.tasks[0].0).await);
            assert_eq!(std::fs::read_to_string(repo.path().join("src/t1.rs")).unwrap(), "half done\n");

            // A merge import deletes nothing, so it is not refused.
            let (status, body) =
                call(&state, Method::POST, "/api/data/import?merge=true", Some(json!({}))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }

        #[tokio::test]
        async fn nothing_deletes_a_spec_while_its_pr_is_being_created() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, _) = reviewing_card(&state, &repo).await;
            // Create PR claimed the card; the spec stays `ready`.
            let card_id = card.id.clone();
            state
                .db
                .call(move |conn| spec_chain_service::begin_pr_creation(conn, &card_id, None))
                .await
                .unwrap();
            let before = snapshot(&state, &repo, &id).await;
            let counts = repos_and_chain_rows(&state).await;

            let reset = Some(json!({ "confirmation": "DELETE" }));
            for (method, path, body, message) in [
                (Method::DELETE, format!("/api/specs/{id}"), None, spec_service::CHAIN_RUNNING_DELETE),
                (Method::DELETE, "/api/repos/repo-1".to_string(), None, spec_service::CHAIN_RUNNING_DELETE),
                (Method::DELETE, "/api/data".to_string(), reset, spec_service::CHAIN_RUNNING_DATA),
                (Method::POST, "/api/data/import".to_string(), Some(json!({})), spec_service::CHAIN_RUNNING_DATA),
            ] {
                let (status, body) = call(&state, method.clone(), &path, body).await;
                assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {body}");
                assert_eq!(body["message"], message, "{method} {path}");
            }

            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(repos_and_chain_rows(&state).await, counts);
            assert_eq!(load_task(&state, &card.id).await.status, TaskStatus::Approved);
        }

        #[tokio::test]
        async fn delete_repo_with_a_finished_chain_deletes_its_chain_cards_and_runs_no_git() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, t1, card, tip) = reviewing_card(&state, &repo).await;
            repo.write("mine.txt", "the user's work\n");
            let branch = current_branch(&repo);
            let mut changes = state.data_emitter.subscribe();

            let (status, body) = call(&state, Method::DELETE, "/api/repos/repo-1", None).await;

            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
            // No orphaned chain cards: they went with their spec.
            assert_eq!(repos_and_chain_rows(&state).await, (0, 0));
            let seen = drain(&mut changes);
            for task in [&t1, &card] {
                assert!(seen.contains(&("task".into(), "deleted".into(), task.id.clone())), "{seen:?}");
            }
            assert!(seen.contains(&("repo".into(), "deleted".into(), "repo-1".into())), "{seen:?}");
            assert!(seen.contains(&("spec".into(), "deleted".into(), String::new())), "{seen:?}");
            let gone = state
                .db
                .call(move |conn| {
                    Ok(matches!(spec_service::get_spec_by_id(conn, &id), Err(crate::error::AppError::NotFound(_))))
                })
                .await
                .unwrap();
            assert!(gone);
            // No git command ran: the checkout, its branch and the user's
            // changes stay.
            assert_eq!((current_branch(&repo), head(&repo)), (branch, tip));
            assert_eq!(std::fs::read_to_string(repo.path().join("mine.txt")).unwrap(), "the user's work\n");
        }

        // ---------------------------------------- spec cards in the task routes

        const CHAIN_OWNED: &str = "This task belongs to a spec chain. Use Retry on the spec.";

        /// The `changes_data` the tests store on the PR card.
        const CARD_CHANGES: &str =
            r#"{"files":[{"path":"src/t1.rs","status":"added","additions":1,"deletions":0}],"diff":"+done"}"#;

        /// A one-task chain whose PR card awaits review after passing checks:
        /// T001 committed, the checkout clean on the spec branch at its commit,
        /// no agent running. Returns the spec id, T001, the card and the tip.
        async fn reviewing_card(state: &AppState, repo: &TestRepo) -> (String, Task, Task, String) {
            let (id, tasks, _) = sent_chain(state, repo, 1).await;
            routes::spec_chain::advance_chain(state, &id).await;
            let tip = commit_task(state, repo, &tasks[0]).await;
            run_finished(state, &tasks[0].id).await;
            let card = chain_tasks(state, &id).await.pop().unwrap();
            assert_eq!((card.kind, card.status.clone()), (TaskKind::SpecPr, TaskStatus::Coding));
            // The verification run ends as its completion handler records it.
            let (card_id, checked) = (card.id.clone(), tip.clone());
            state
                .db
                .call(move |conn| {
                    let checks = crate::models::task::SpecPrVerification {
                        result: "done".into(),
                        tests: "pass".into(),
                        notes: "All checks pass.".into(),
                        dirty_files: vec![],
                        commit_sha: Some(checked),
                    };
                    spec_chain_service::record_verification(conn, &card_id, &checks, CARD_CHANGES)
                })
                .await
                .unwrap();
            for run in [&tasks[0].id, &card.id] {
                state.agent_service.untrack_for_test(run).await;
            }
            assert_eq!(load_spec(state, &id).await.status, SpecStatus::Ready);
            (id, load_task(state, &tasks[0].id).await, load_task(state, &card.id).await, tip)
        }

        async fn post_task(state: &AppState, id: &str, action: &str, body: Option<serde_json::Value>) -> (StatusCode, serde_json::Value) {
            call(state, Method::POST, &format!("/api/tasks/{id}/{action}"), body).await
        }

        fn chat_messages(history: &[SSEEvent]) -> Vec<serde_json::Value> {
            history
                .iter()
                .filter(|e| e.event_type == SSEEventType::ChatMessage)
                .map(|e| e.data.clone())
                .collect()
        }

        #[tokio::test]
        async fn spec_cards_refuse_the_standard_task_actions() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, t1, card, _) = reviewing_card(&state, &repo).await;
            let before = snapshot(&state, &repo, &id).await;

            for (task, which) in [(&t1, "T001"), (&card, "the PR card")] {
                let path = |action: &str| format!("/api/tasks/{}{action}", task.id);
                let refused = [
                    (Method::PATCH, path(""), Some(json!({ "title": "Renamed" })), "Spec tasks are managed by their spec."),
                    (Method::POST, path("/execute"), None, CHAIN_OWNED),
                    (Method::POST, path("/start"), None, CHAIN_OWNED),
                    (Method::POST, path("/approve-plan"), None, CHAIN_OWNED),
                    (Method::POST, path("/extend"), None, CHAIN_OWNED),
                    (Method::DELETE, path(""), None, "Spec tasks are removed with their spec."),
                ];
                for (method, path, body, message) in refused {
                    let (status, body) = call(&state, method.clone(), &path, body).await;
                    assert_eq!(status, StatusCode::CONFLICT, "{which} {method} {path}: {body}");
                    assert_eq!(body["message"], message, "{which} {method} {path}");
                }
            }

            let feedback = Some(json!({ "feedback": "Rename it", "message": "Rename it" }));
            for (task, action, message) in [
                (&card, "request-changes", "Send the change request in the chat before creating the PR."),
                (&t1, "request-changes", CHAIN_OWNED),
                (&t1, "feedback", "Use Retry on the spec."),
                (&t1, "approve", CHAIN_OWNED),
                (&t1, "pr-merged", CHAIN_OWNED),
                (&t1, "pr-closed", CHAIN_OWNED),
                (&t1, "mark-done", CHAIN_OWNED),
            ] {
                let (status, body) = post_task(&state, &task.id, action, feedback.clone()).await;
                assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
                assert_eq!(body["message"], message, "{action}");
            }
            // No agent runs for either card: nothing to cancel.
            for task in [&t1, &card] {
                let (status, body) = post_task(&state, &task.id, "cancel", None).await;
                assert_eq!(status, StatusCode::CONFLICT, "cancel: {body}");
            }

            // Nothing changed: no status, no agent, no git, both cards kept.
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(load_task(&state, &t1.id).await.title, t1.title);
            let after = load_task(&state, &card.id).await;
            assert_eq!((after.title, after.error, after.run_note), (card.title.clone(), None, None));
            assert!(chat_messages(&state.sse_emitter.get_history(&card.id).await).is_empty());
        }

        #[tokio::test]
        async fn an_orphaned_spec_task_is_deleted_without_git() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            state
                .db
                .call(|conn| {
                    conn.execute(
                        "INSERT INTO tasks (id, title, description, repo_url, repository_id, kind, spec_order, status) \
                         VALUES ('orphan-1', 't', 'd', 'u', 'repo-1', 'spec_task', 1, 'failed')",
                        [],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
            repo.write("README.md", "# the user's edit\n");
            let base = head(&repo);

            let (status, body) = call(&state, Method::DELETE, "/api/tasks/orphan-1", None).await;

            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
            let gone = state
                .db
                .call(|conn| {
                    Ok(matches!(
                        task_service::get_task_by_id(conn, "orphan-1"),
                        Err(crate::error::AppError::NotFound(_))
                    ))
                })
                .await
                .unwrap();
            assert!(gone);
            assert_eq!((current_branch(&repo), head(&repo)), ("main".to_string(), base));
            assert_eq!(std::fs::read_to_string(repo.path().join("README.md")).unwrap(), "# the user's edit\n");
        }

        #[tokio::test]
        async fn the_changes_of_a_spec_card_are_only_what_it_stored() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (_, t1, card, _) = reviewing_card(&state, &repo).await;
            // The user's own edits never show as the cards' work.
            repo.write("mine.txt", "the user's work\n");
            repo.write("src/t1.rs", "edited by hand\n");

            let (status, body) = call(&state, Method::GET, &format!("/api/tasks/{}/changes", card.id), None).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body, serde_json::from_str::<serde_json::Value>(CARD_CHANGES).unwrap());

            // Nothing stored: no changes, never the working tree.
            let t1_id = t1.id.clone();
            state
                .db
                .call(move |conn| {
                    conn.execute("UPDATE tasks SET changes_data = NULL WHERE id = ?1", [&t1_id])?;
                    Ok(())
                })
                .await
                .unwrap();
            let (status, body) = call(&state, Method::GET, &format!("/api/tasks/{}/changes", t1.id), None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body, json!({ "files": [], "diff": "" }));
        }

        #[tokio::test]
        async fn a_change_request_on_a_dirty_checkout_is_refused() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, _) = reviewing_card(&state, &repo).await;
            repo.write("mine.txt", "the user's work\n");
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) =
                post_task(&state, &card.id, "feedback", Some(json!({ "message": "Rename it" }))).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "DIRTY_TREE");
            assert_eq!(body["details"][0]["message"], "mine.txt");
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(before.status, SpecStatus::Ready);
            assert_eq!(load_task(&state, &card.id).await.error, None);
            assert!(chat_messages(&state.sse_emitter.get_history(&card.id).await).is_empty());
        }

        #[tokio::test]
        async fn a_change_request_runs_the_changes_agent_on_the_spec_branch() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, tip) = reviewing_card(&state, &repo).await;
            let branch = current_branch(&repo);
            let starts = captured(&state).len();
            let mut changes = state.data_emitter.subscribe();

            let (status, body) =
                post_task(&state, &card.id, "feedback", Some(json!({ "message": "Rename the greeting" }))).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            let running = load_task(&state, &card.id).await;
            assert_eq!(running.status, TaskStatus::Coding);
            assert_eq!(running.run_note.as_deref(), Some("Rename the greeting"));
            assert_eq!(running.error, None);
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Generating);

            let all = captured(&state);
            assert_eq!(all.len(), starts + 1);
            let start = all.last().unwrap();
            assert_eq!(start.entity_id, card.id);
            assert_eq!(start.cwd, repo.path());
            assert_eq!(start.plan_only, Some(false));
            for needle in ["You are the review-changes agent", "Rename the greeting", "Task 1", &tip[..7], "npm test"] {
                assert!(start.prompt.contains(needle), "missing {needle}");
            }

            assert_eq!(statuses(&state, &card.id).await.last().map(String::as_str), Some("coding"));
            let chat = chat_messages(&state.sse_emitter.get_history(&card.id).await);
            assert_eq!(chat.len(), 1, "{chat:?}");
            assert_eq!((chat[0]["role"].as_str(), chat[0]["content"].as_str()), (Some("user"), Some("Rename the greeting")));
            let seen = drain(&mut changes);
            assert!(seen.contains(&("task".into(), "updated".into(), card.id.clone())), "{seen:?}");
            assert!(seen.contains(&("spec".into(), "updated".into(), id.clone())), "{seen:?}");
            // The checkout is not touched.
            assert_eq!((current_branch(&repo), head(&repo)), (branch, tip));
        }

        #[tokio::test]
        async fn a_change_request_starts_from_the_cards_last_commit() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (_, _, card, _) = reviewing_card(&state, &repo).await;
            // A first change request was committed by its run.
            let card_id = card.id.clone();
            state
                .db
                .call(move |conn| spec_chain_service::begin_pr_changes(conn, &card_id, "First", None))
                .await
                .unwrap();
            repo.write("src/t1.rs", "first\n");
            let first = repo.commit("Review changes: First");
            let (card_id, sha) = (card.id.clone(), first.clone());
            state
                .db
                .call(move |conn| spec_chain_service::record_pr_changes(conn, &card_id, Ok((sha, CARD_CHANGES.into()))))
                .await
                .unwrap();

            // From the card's own commit: accepted.
            let (status, body) = post_task(&state, &card.id, "feedback", Some(json!({ "message": "Second" }))).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(load_task(&state, &card.id).await.status, TaskStatus::Coding);

            // That run ends without a commit; then the user commits on top of
            // the card's commit: the next one goes on from there.
            let card_id = card.id.clone();
            state
                .db
                .call(move |conn| spec_chain_service::record_pr_changes(conn, &card_id, Err("Stopped.".into())))
                .await
                .unwrap();
            state.agent_service.untrack_for_test(&card.id).await;
            repo.write("hand.txt", "mine\n");
            let by_hand = repo.commit("By hand");

            let (status, body) = post_task(&state, &card.id, "feedback", Some(json!({ "message": "Third" }))).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            let running = load_task(&state, &card.id).await;
            assert_eq!((running.status, running.error), (TaskStatus::Coding, None));
            assert_eq!(running.commit_sha.as_deref(), Some(by_hand.as_str()));
            assert!(running.changes_data.unwrap().contains("hand.txt"));
            let recorded = format!("Recorded your commits up to {}.", &by_hand[..7]);
            assert!(logs(&state.sse_emitter.get_history(&card.id).await).contains(&recorded));

            // A branch without the card's commit is refused: there is nothing to
            // go on from.
            let card_id = card.id.clone();
            state
                .db
                .call(move |conn| spec_chain_service::record_pr_changes(conn, &card_id, Err("Stopped.".into())))
                .await
                .unwrap();
            state.agent_service.untrack_for_test(&card.id).await;
            let branch = current_branch(&repo);
            repo.git(&["switch", "-q", "main"]);
            repo.git(&["update-ref", &format!("refs/heads/{branch}"), &first]);
            repo.git(&["switch", "-q", &branch]);

            let (status, body) = post_task(&state, &card.id, "feedback", Some(json!({ "message": "Fourth" }))).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "HEAD_MOVED");
            let message = format!(
                "The spec branch no longer has the card's last commit ({0}). Put the branch back at {0}, then try again.",
                &by_hand[..7]
            );
            assert_eq!(body["message"], message);
            let after = load_task(&state, &card.id).await;
            assert_eq!((after.status, after.commit_sha), (TaskStatus::AwaitingReview, Some(by_hand)));
        }

        /// A reviewing card whose change request `request` was committed just
        /// before the server stopped, then restarted. Returns the spec id, the
        /// card and that unrecorded commit.
        async fn card_with_an_unrecorded_change(
            state: &AppState,
            repo: &TestRepo,
            request: &str,
        ) -> (String, Task, String) {
            let (id, _, card, tip) = reviewing_card(state, repo).await;
            let (card_id, note) = (card.id.clone(), request.to_string());
            state
                .db
                .call(move |conn| spec_chain_service::begin_pr_changes(conn, &card_id, &note, None))
                .await
                .unwrap();
            repo.write("src/t1.rs", "renamed\n");
            let sha = server_commit(repo, &tip, &format!("Review changes: {request}")).await;
            reset_interrupted_runs(&state.db).await;
            let card = load_task(state, &card.id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            assert_eq!(card.error.as_deref(), Some(spec_chain_service::CHANGES_RESTART_NOTE));
            assert_eq!(card.commit_sha, None);
            (id, card, sha)
        }

        /// The card has the recovered commit, its changes and no stale error.
        async fn assert_card_recovered(state: &AppState, card_id: &str, sha: &str) {
            let card = load_task(state, card_id).await;
            assert_eq!((card.commit_sha.as_deref(), card.error), (Some(sha), None));
            let stored: serde_json::Value = serde_json::from_str(card.changes_data.as_deref().unwrap()).unwrap();
            assert_eq!(stored["files"][0]["path"], "src/t1.rs");
            assert_eq!(stored["files"][0]["oldContent"], "", "diffed from the spec's base");
            assert_eq!(stored["files"][0]["newContent"], "renamed\n");
            assert!(logs(&state.sse_emitter.get_history(card_id).await).contains(&recovered(sha)));
        }

        #[tokio::test]
        async fn a_change_request_goes_on_from_an_unrecorded_change() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, card, sha) = card_with_an_unrecorded_change(&state, &repo, "Rename it").await;
            let starts = captured(&state).len();

            let (status, body) = post_task(&state, &card.id, "feedback", Some(json!({ "message": "Second" }))).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_card_recovered(&state, &card.id, &sha).await;
            let running = load_task(&state, &card.id).await;
            assert_eq!((running.status, running.run_note.as_deref()), (TaskStatus::Coding, Some("Second")));
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Generating);
            let all = captured(&state);
            assert_eq!(all.len(), starts + 1);
            assert_eq!(all[starts].entity_id, card.id);
            // The run starts, and its commit will be checked, at the new tip.
            let tip = state.db.call(move |conn| spec_chain_service::pr_tip(conn, &id)).await.unwrap();
            assert_eq!((tip.as_deref(), head(&repo)), (Some(sha.as_str()), sha.clone()));
        }

        #[tokio::test]
        async fn a_refused_change_request_leaves_the_unrecorded_change_for_create_pr_to_report() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, card, sha) = card_with_an_unrecorded_change(&state, &repo, "Rename it").await;
            let origin = TestRepo::new_bare();
            repo.git(&["remote", "add", "origin", origin.path().to_str().unwrap()]);
            repo.write("mine.txt", "the user's work\n");
            let before = snapshot(&state, &repo, &id).await;

            let (status, body) = post_task(&state, &card.id, "feedback", Some(json!({ "message": "Second" }))).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "DIRTY_TREE");
            assert_eq!(snapshot(&state, &repo, &id).await, before);
            let after = load_task(&state, &card.id).await;
            assert_eq!(after.commit_sha, None, "nothing is recorded");
            assert_eq!(after.error.as_deref(), Some(spec_chain_service::CHANGES_RESTART_NOTE));
            assert!(!logs(&state.sse_emitter.get_history(&card.id).await).contains(&recovered(&sha)));

            // So Create PR still stops to have it reviewed.
            std::fs::remove_file(repo.path().join("mine.txt")).unwrap();
            let (status, body) = post_task(&state, &card.id, "approve", None).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            let message = body["message"].as_str().unwrap();
            assert!(message.starts_with("A change request was committed just before the server stopped"), "{message}");
            assert_card_recovered(&state, &card.id, &sha).await;
            assert_eq!(repo.git(&["ls-remote", "origin"]), "", "nothing was pushed");
        }

        #[tokio::test]
        async fn create_pr_stops_once_to_have_an_unrecorded_change_reviewed() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, card, sha) = card_with_an_unrecorded_change(&state, &repo, "Rename it").await;
            let origin = TestRepo::new_bare();
            repo.git(&["remote", "add", "origin", origin.path().to_str().unwrap()]);
            // Uncommitted work does not hide it: the user must know first.
            repo.write("mine.txt", "the user's work\n");

            let (status, body) = post_task(&state, &card.id, "approve", None).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(
                body["message"],
                format!(
                    "A change request was committed just before the server stopped ({}). It is recorded on the card now: review it, then create the PR again.",
                    &sha[..7]
                )
            );
            assert_card_recovered(&state, &card.id, &sha).await;
            assert_eq!(load_task(&state, &card.id).await.status, TaskStatus::AwaitingReview);
            assert!(!statuses(&state, &card.id).await.contains(&"approved".to_string()));
            assert_eq!(repo.git(&["ls-remote", "origin"]), "", "nothing was pushed");
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Ready);

            // Asked again, the precheck passes and the card is claimed. This
            // origin then has no provider to create the PR on.
            std::fs::remove_file(repo.path().join("mine.txt")).unwrap();
            let (status, body) = post_task(&state, &card.id, "approve", None).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            let error = load_task(&state, &card.id).await.error.unwrap_or_default();
            assert!(error.contains("Cannot parse GitHub owner/repo from URL"), "{error}");
            assert!(statuses(&state, &card.id).await.contains(&"approved".to_string()));
        }

        #[tokio::test]
        async fn create_pr_needs_a_clean_checkout_on_the_spec_branch() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, _) = reviewing_card(&state, &repo).await;
            let origin = TestRepo::new_bare();
            repo.git(&["remote", "add", "origin", origin.path().to_str().unwrap()]);

            repo.write("mine.txt", "the user's work\n");
            let (status, body) = post_task(&state, &card.id, "approve", None).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "DIRTY_TREE");

            std::fs::remove_file(repo.path().join("mine.txt")).unwrap();
            repo.git(&["switch", "-q", "main"]);
            let before = snapshot(&state, &repo, &id).await;
            let (status, body) = post_task(&state, &card.id, "approve", None).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "WRONG_BRANCH");

            assert_eq!(snapshot(&state, &repo, &id).await, before);
            let after = load_task(&state, &card.id).await;
            assert_eq!((after.status, after.error), (TaskStatus::AwaitingReview, None));
            assert!(!statuses(&state, &card.id).await.contains(&"approved".to_string()));
            assert_eq!(repo.git(&["ls-remote", "origin"]), "", "nothing was pushed");
        }

        #[tokio::test]
        async fn create_pr_without_a_github_or_gitlab_origin_returns_the_card_to_review() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, tip) = reviewing_card(&state, &repo).await;
            let branch = current_branch(&repo);

            // No origin at all.
            let (status, body) = post_task(&state, &card.id, "approve", None).await;

            // The page shows the message of a 409 as it is: only the reason.
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            let error = "Failed to create PR: The checkout has no origin remote to push the spec branch to.";
            assert_eq!(body, json!({ "error": "Conflict", "message": error }));
            let after = load_task(&state, &card.id).await;
            assert_eq!((after.status, after.error.as_deref()), (TaskStatus::AwaitingReview, Some(error)));
            // The card goes on: only a warning on its log.
            assert_eq!(errors(&state, &card.id).await, Vec::<String>::new());
            assert!(logs(&state.sse_emitter.get_history(&card.id).await).contains(&error.to_string()));
            assert_eq!(statuses(&state, &card.id).await.last().map(String::as_str), Some("awaiting_review"));

            let args = json!({ "task_id": card.id });
            let result = crate::mcp::tools::call_tool(&state, "approve_changes", args).await;
            assert_eq!(result["isError"], true, "{result}");
            assert_eq!(result["content"][0]["text"], format!("approve_changes: Conflict: {error}"));

            // An origin that is neither GitHub nor GitLab: a bare repo by path.
            let origin = TestRepo::new_bare();
            repo.git(&["remote", "add", "origin", origin.path().to_str().unwrap()]);

            let (status, body) = post_task(&state, &card.id, "approve", None).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            let after = load_task(&state, &card.id).await;
            assert_eq!(after.status, TaskStatus::AwaitingReview);
            let error = after.error.unwrap_or_default();
            assert!(error.starts_with("Failed to create PR: Cannot parse GitHub owner/repo from URL: "), "{error}");
            assert_eq!(repo.git(&["ls-remote", "origin"]), "", "nothing was pushed");
            assert_eq!(after.pr_url, None);
            let spec = load_spec(&state, &id).await;
            assert_eq!((spec.stage, spec.status), (SpecStage::Sent, SpecStatus::Ready));
            assert_eq!((current_branch(&repo), head(&repo)), (branch, tip));
        }

        /// A page reload during Create PR: the server drops the request.
        #[tokio::test]
        async fn create_pr_settles_the_card_after_its_request_is_dropped() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (_, _, card, _) = reviewing_card(&state, &repo).await;
            let origin = TestRepo::new_bare();
            repo.git(&["remote", "add", "origin", origin.path().to_str().unwrap()]);

            // Dropped as soon as the card is claimed.
            tokio::select! {
                biased;
                _ = async {
                    while !statuses(&state, &card.id).await.contains(&"approved".to_string()) {
                        tokio::task::yield_now().await;
                    }
                } => {}
                _ = post_task(&state, &card.id, "approve", None) => {}
            }

            wait_until("the card to settle", || async {
                load_task(&state, &card.id).await.status == TaskStatus::AwaitingReview
            })
            .await;
            let error = load_task(&state, &card.id).await.error.unwrap_or_default();
            assert!(error.contains("Cannot parse GitHub owner/repo from URL"), "{error}");
        }

        /// The same with the push held, through [`create_claimed_pr`]: the
        /// route would need a GitHub or GitLab origin to get that far.
        #[tokio::test]
        async fn a_dropped_create_pr_still_pushes_and_settles_the_card() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, tip) = reviewing_card(&state, &repo).await;
            let origin = TestRepo::new_bare();
            repo.git(&["remote", "add", "origin", origin.path().to_str().unwrap()]);
            // Held until the test lets it go, or for about 30 seconds.
            repo.hook(
                "pre-push",
                "touch .git/held\ni=0\nwhile [ ! -e .git/go ] && [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done\n",
            );
            let (path, branch) = (repo.path().to_path_buf(), current_branch(&repo));
            let opening = async move {
                checkout_git::push_branch(&path, &branch).await?;
                Ok(SpecPr::Opened { url: "https://example.invalid/pr/7".to_string(), number: 7, warnings: vec![] })
            };

            tokio::select! {
                _ = create_claimed_pr(&state, &card.id, &id, None, opening) => panic!("the push was not held"),
                _ = wait_until("the push to start", || async { repo.path().join(".git/held").exists() }) => {}
            }
            assert_eq!(load_task(&state, &card.id).await.status, TaskStatus::Approved);
            repo.write(".git/go", "");

            wait_until("the card to settle", || async {
                load_task(&state, &card.id).await.status != TaskStatus::Approved
            })
            .await;
            let after = load_task(&state, &card.id).await;
            assert_eq!((after.status, after.error), (TaskStatus::PrCreated, None));
            assert_eq!(
                (after.pr_url.as_deref(), after.pr_number),
                (Some("https://example.invalid/pr/7"), Some(7))
            );
            assert!(repo.git(&["ls-remote", "origin"]).starts_with(&tip));
        }

        #[tokio::test]
        async fn a_create_pr_that_panics_returns_the_card_to_review() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, _) = reviewing_card(&state, &repo).await;

            let created = create_claimed_pr(&state, &card.id, &id, None, async { panic!("on purpose") }).await;

            let after = load_task(&state, &card.id).await;
            assert_eq!(after.status, TaskStatus::AwaitingReview);
            let error = after.error.unwrap_or_default();
            assert_eq!(
                error,
                "Failed to create PR: It stopped unexpectedly. Check whether the PR was created before trying again."
            );
            assert!(matches!(created, Err(crate::error::AppError::Conflict(message)) if message == error));
            assert_eq!(statuses(&state, &card.id).await.last().map(String::as_str), Some("awaiting_review"));
        }

        #[tokio::test]
        async fn marking_the_spec_pr_merged_or_closed_closes_the_spec() {
            for (action, merged) in [("pr-merged", true), ("pr-closed", false)] {
                let repo = TestRepo::new();
                let state = chain_state(&repo).await;
                let (id, _, card, _) = reviewing_card(&state, &repo).await;
                let card_id = card.id.clone();
                state
                    .db
                    .call(move |conn| {
                        conn.execute(
                            "UPDATE tasks SET status = 'pr_created', pr_url = 'https://example.invalid/pr/7' WHERE id = ?1",
                            [&card_id],
                        )?;
                        Ok(())
                    })
                    .await
                    .unwrap();
                let mut changes = state.data_emitter.subscribe();

                let (status, body) = post_task(&state, &card.id, action, None).await;

                assert_eq!(status, StatusCode::OK, "{action}: {body}");
                let (task_status, spec_status) = if merged {
                    (TaskStatus::Done, SpecStatus::Ready)
                } else {
                    (TaskStatus::Canceled, SpecStatus::Cancelled)
                };
                assert_eq!(load_task(&state, &card.id).await.status, task_status, "{action}");
                let spec = load_spec(&state, &id).await;
                assert_eq!((spec.stage, spec.status), (SpecStage::Closed, spec_status), "{action}");
                let seen = drain(&mut changes);
                assert!(seen.contains(&("task".into(), "updated".into(), card.id.clone())), "{seen:?}");
                assert!(seen.contains(&("spec".into(), "updated".into(), id.clone())), "{seen:?}");
            }
        }

        #[tokio::test]
        async fn the_spec_pr_is_not_marked_merged_before_its_pr_exists() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, _) = reviewing_card(&state, &repo).await;

            let (status, body) = post_task(&state, &card.id, "pr-merged", None).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(load_task(&state, &card.id).await.status, TaskStatus::AwaitingReview);
            let spec = load_spec(&state, &id).await;
            assert_eq!((spec.stage, spec.status), (SpecStage::Sent, SpecStatus::Ready));
        }

        #[tokio::test]
        async fn marking_the_spec_pr_done_closes_the_spec_and_leaves_the_checkout_alone() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, _) = reviewing_card(&state, &repo).await;
            repo.write("mine.txt", "the user's work\n");
            let before = snapshot(&state, &repo, &id).await;
            let mut changes = state.data_emitter.subscribe();

            let (status, body) = post_task(&state, &card.id, "mark-done", None).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body, json!({ "status": "done", "message": "Marked as done." }));
            let done = load_task(&state, &card.id).await;
            assert_eq!((done.status, done.error, done.pr_url), (TaskStatus::Done, None, None));
            let after = snapshot(&state, &repo, &id).await;
            assert_eq!((after.stage, after.status), (SpecStage::Closed, SpecStatus::Ready));
            assert_eq!(
                (after.branch, after.head, after.changes, after.starts),
                (before.branch, before.head, before.changes, before.starts)
            );
            let expected: Vec<(String, String, String)> = vec![
                ("task".into(), "updated".into(), card.id.clone()),
                ("spec".into(), "updated".into(), id.clone()),
            ];
            assert_eq!(drain(&mut changes), expected);
        }

        #[tokio::test]
        async fn mark_done_is_refused_while_a_run_has_the_card_and_for_a_standard_task() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, _, card, _) = reviewing_card(&state, &repo).await;
            let card_id = card.id.clone();
            state
                .db
                .call(move |conn| {
                    spec_chain_service::begin_pr_changes(conn, &card_id, "Rename it", None)?;
                    conn.execute(
                        "INSERT INTO tasks (id, title, description, repo_url, repository_id, status) \
                         VALUES ('standard-1', 't', 'd', 'u', 'repo-1', 'awaiting_review')",
                        [],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
            let before = snapshot(&state, &repo, &id).await;
            let mut changes = state.data_emitter.subscribe();

            let (status, body) = post_task(&state, &card.id, "mark-done", None).await;

            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["message"], "The PR card can't be marked as done now (status: coding).");
            assert_eq!(snapshot(&state, &repo, &id).await, before);

            let (status, body) = post_task(&state, "standard-1", "mark-done", None).await;

            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["message"], "Task standard-1 is not a spec_pr task.");
            assert_eq!(load_task(&state, "standard-1").await.status, TaskStatus::AwaitingReview);
            assert!(drain(&mut changes).is_empty());
        }

        #[tokio::test]
        async fn cancel_of_a_running_spec_task_only_stops_its_agent() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 2).await;
            routes::spec_chain::advance_chain(&state, &id).await;
            let t1 = tasks[0].id.clone();
            assert!(state.agent_service.is_running(&t1).await);

            let (status, body) = post_task(&state, &t1, "cancel", None).await;

            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(state.agent_service.cancel_requested(&t1).await);
            // The run's completion records the outcome, not the route.
            let task = load_task(&state, &t1).await;
            assert_eq!((task.status, task.error), (TaskStatus::Coding, None));
            assert!(!statuses(&state, &t1).await.contains(&"canceled".to_string()));
            assert_eq!(load_spec(&state, &id).await.status, SpecStatus::Generating);
            // Until its run is over, a message starts nothing.
            let (status, body) = post_task(&state, &t1, "feedback", Some(json!({ "message": "Go on" }))).await;
            assert_eq!((status, body["message"].as_str()), (StatusCode::CONFLICT, Some(TASK_TAKES_NO_MESSAGE)), "{body}");
        }

        /// What a message to a running spec task gets: canceling the task would not
        /// let the user send it.
        const TASK_TAKES_NO_MESSAGE: &str = "The agent can't take messages while it works. Once the spec's tasks are done, ask for changes on its PR card.";

        #[tokio::test]
        async fn a_message_to_a_running_card_says_when_it_can_be_sent() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, tasks, _) = sent_chain(&state, &repo, 1).await;
            let refuses = |card: String, expected: &'static str| {
                let state = state.clone();
                async move {
                    let (status, body) = post_task(&state, &card, "feedback", Some(json!({ "message": "Go on" }))).await;
                    assert_eq!((status, body["message"].as_str()), (StatusCode::CONFLICT, Some(expected)), "{body}");
                    let args = json!({ "task_id": card, "message": "Go on" });
                    let result = crate::mcp::tools::call_tool(&state, "send_feedback", args).await;
                    assert_eq!(result["isError"], true, "{result}");
                    let text = result["content"][0]["text"].as_str().unwrap();
                    assert_eq!(text, format!("send_feedback: Conflict: {expected}"));
                    assert!(chat_messages(&state.sse_emitter.get_history(&card).await).is_empty());
                    assert_eq!(load_task(&state, &card).await.status, TaskStatus::Coding);
                }
            };

            routes::spec_chain::advance_chain(&state, &id).await;
            refuses(tasks[0].id.clone(), TASK_TAKES_NO_MESSAGE).await;

            // The checks of its PR card, which goes back to review when they end or are canceled.
            commit_task(&state, &repo, &tasks[0]).await;
            run_finished(&state, &tasks[0].id).await;
            let card = chain_tasks(&state, &id).await.pop().unwrap();
            assert_eq!(card.kind, TaskKind::SpecPr);
            refuses(card.id, "The agent can't take messages while it works. Wait for it to finish, or cancel it and then send your message.").await;
        }

        #[tokio::test]
        async fn the_mcp_tools_refuse_spec_tasks_like_the_routes() {
            let repo = TestRepo::new();
            let state = chain_state(&repo).await;
            let (id, t1, card, _) = reviewing_card(&state, &repo).await;
            let before = snapshot(&state, &repo, &id).await;

            for (tool, task, expected) in [
                ("execute_task", &t1, CHAIN_OWNED),
                ("execute_task", &card, CHAIN_OWNED),
                ("start_task", &t1, CHAIN_OWNED),
                ("delete_task", &t1, "Spec tasks are removed with their spec."),
                ("delete_task", &card, "Spec tasks are removed with their spec."),
                ("update_task", &t1, "Spec tasks are managed by their spec."),
                ("request_changes", &card, "Send the change request in the chat before creating the PR."),
            ] {
                let args = json!({ "task_id": task.id, "title": "Renamed", "feedback": "Rename it" });
                let result = crate::mcp::tools::call_tool(&state, tool, args).await;
                assert_eq!(result["isError"], true, "{tool}: {result}");
                let text = result["content"][0]["text"].as_str().unwrap_or_default();
                assert!(text.contains(expected), "{tool}: {text}");
            }

            assert_eq!(snapshot(&state, &repo, &id).await, before);
            assert_eq!(load_task(&state, &t1.id).await.title, t1.title);
        }

        // ---------------------------------------------------------- startup

        #[tokio::test]
        async fn startup_resets_an_interrupted_chain_before_other_spec_runs() {
            let state = migrated_test_state(&unique_data_dir()).await;
            let id = seed_spec(&state, sendable(2)).await;
            let spec_id = id.clone();
            let tasks = state
                .db
                .call(move |conn| {
                    let plan = SendPlan {
                        branch_name: "spec/x-12345678".into(),
                        base_branch: "main".into(),
                        base_commit: "base000".into(),
                    };
                    let tasks = spec_chain_service::begin_send(conn, &spec_id, &plan)?;
                    spec_chain_service::begin_task_run(conn, &tasks[0].id, "base000", None)?;
                    Ok(tasks)
                })
                .await
                .unwrap();
            // A refine run, interrupted too: reset_interrupted_specs still runs.
            let refining = seed_spec(
                &state,
                UpdateSpecInput { status: Some(SpecStatus::Generating), ..Default::default() },
            )
            .await;

            reset_interrupted_runs(&state.db).await;

            let spec = load_spec(&state, &id).await;
            assert_eq!((spec.stage, spec.status), (SpecStage::Sent, SpecStatus::Failed));
            let t1 = load_task(&state, &tasks[0].id).await;
            assert_eq!(t1.status, TaskStatus::Failed);
            assert_eq!(t1.error.as_deref(), Some(spec_chain_service::RESTART_NOTE));
            assert_eq!(load_task(&state, &tasks[1].id).await.status, TaskStatus::Draft);
            let stored = |entity: String| {
                let db = state.db.clone();
                async move {
                    db.call(move |conn| task_event_service::get_events_for_entity(conn, &entity))
                        .await
                        .unwrap()
                }
            };
            let t1_events = stored(t1.id.clone()).await;
            assert_eq!(
                events(&t1_events, SSEEventType::Error, "message"),
                vec![spec_chain_service::RESTART_NOTE]
            );
            // Not processed twice: the spec run reset left the sent spec alone.
            assert!(stored(id.clone()).await.is_empty());
            assert_eq!(load_spec(&state, &refining).await.status, SpecStatus::Failed);
        }

        // ----------------------------------------------------------- legacy

        #[tokio::test]
        async fn the_legacy_approve_route_is_gone() {
            let state = migrated_test_state(&unique_data_dir()).await;
            let id = seed_spec(&state, sendable(1)).await;
            let router = build_router(state.clone(), None);

            let (status, body) =
                send(&router, Method::POST, &format!("/api/specs/{id}/approve"), None).await;

            assert!(
                matches!(status, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED),
                "{status}: {body}"
            );
            let tasks: i64 = state
                .db
                .call(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0))?))
                .await
                .unwrap();
            assert_eq!(tasks, 0);
            assert!(load_spec(&state, &id).await.task_id.is_none());
        }
    }
}

//! The port the server listens on, and how it stops serving.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::CONTENT_TYPE;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use futures::StreamExt;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// How long a stopping server waits for its events to be stored. They are
/// written at least every half second.
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

/// Listens on `port`, on every interface, with a socket that is the server's
/// only.
///
/// On Windows every process the server starts inherits a socket made by
/// [`TcpListener::bind`], and the connections accepted from it. One that
/// outlives the server (VS Code, the browser) would keep the port taken, and
/// the browser's tabs connected to nobody. The standard library's socket is not
/// inherited, nor are its connections.
fn listen(port: u16) -> io::Result<TcpListener> {
    let listener = std::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port)))?;
    listener.set_nonblocking(true)?;
    TcpListener::from_std(listener)
}

/// Listens on the first available port, starting from the given one.
pub(crate) fn listen_from(start: u16, max_attempts: u16) -> anyhow::Result<TcpListener> {
    for i in 0..max_attempts {
        let port = start + i;
        match listen(port) {
            Ok(listener) => return Ok(listener),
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

/// Serves `app` until `stop`, then lets the requests in progress end. Event
/// streams never do, so they are ended.
pub(crate) async fn serve(
    listener: TcpListener,
    app: Router,
    stop: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let stopping = CancellationToken::new();
    let app = app.layer(middleware::from_fn_with_state(stopping.clone(), end_event_stream));
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            stop.await;
            stopping.cancel();
        })
        .await
}

/// Ends the response once the server is `stopping`, if it is an event stream.
async fn end_event_stream(State(stopping): State<CancellationToken>, request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    let content_type = response.headers().get(CONTENT_TYPE);
    if !content_type.is_some_and(|value| value.as_bytes().starts_with(b"text/event-stream")) {
        return response;
    }
    response.map(|body| Body::from_stream(body.into_data_stream().take_until(stopping.cancelled_owned())))
}

/// Waits until the events emitted so far are stored. `persistence` ends once
/// nothing can emit any more; a running agent still can, and is not waited for.
pub(crate) async fn flush_events(persistence: JoinHandle<()>) {
    match tokio::time::timeout(FLUSH_LIMIT, persistence).await {
        Ok(_) => info!("SSE event persistence flushed"),
        Err(_) => warn!("Not waiting for what is still running: agents are stopped with the server"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::convert::Infallible;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use axum::response::sse::{Event, KeepAlive, Sse};
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::Notify;
    use tokio::time::timeout;

    use crate::db::Database;
    use crate::services::task_event_service;
    use crate::utils::SSEEmitter;

    /// More than anything here takes, also on a busy machine.
    const LONG: Duration = Duration::from_secs(15);

    /// What an agent or VS Code is to the port: a program the server started,
    /// which is still there when the server is gone.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_program_the_server_started_keeps_neither_its_port_nor_its_connections() {
        use std::os::windows::process::CommandExt;
        use std::process::{Child, Command, Stdio};

        struct Program(Child);
        impl Drop for Program {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let listener = listen(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut tab = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (connection, _) = listener.accept().await.unwrap();
        let mut program = Program(
            Command::new("ping")
                .args(["-n", "120", "127.0.0.1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .spawn()
                .unwrap(),
        );

        // All the server had open closes when it ends.
        drop((listener, connection));

        let left = timeout(LONG, tab.read(&mut [0; 1])).await;
        assert_eq!(left.expect("the browser tab still sees a server").unwrap(), 0);
        listen(port).expect("the port is still taken");
        assert!(program.0.try_wait().unwrap().is_none(), "the program must still be running");
    }

    /// Sends a GET and returns the connection, once the answer began.
    async fn open(port: u16, path: &str) -> TcpStream {
        let mut connection = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        connection.write_all(request.as_bytes()).await.unwrap();
        connection
    }

    #[tokio::test]
    async fn stopping_ends_event_streams_and_waits_for_other_requests() {
        let (asked, finish) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let slow = {
            let (asked, finish) = (Arc::clone(&asked), Arc::clone(&finish));
            move || async move {
                asked.notify_one();
                finish.notified().await;
                "finished"
            }
        };
        let events = || async {
            let first = tokio_stream::once(Ok::<_, Infallible>(Event::default().data("hello")));
            let endless = tokio_stream::StreamExt::chain(first, tokio_stream::pending());
            Sse::new(endless).keep_alive(KeepAlive::default())
        };
        let app = Router::new().route("/slow", get(slow)).route("/events", get(events));
        let listener = listen(0).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(Notify::new());
        let stopped = Arc::clone(&stop);
        let mut server = tokio::spawn(serve(listener, app, async move { stopped.notified().await }));

        let mut tab = open(port, "/events").await;
        let mut seen = String::new();
        while !seen.contains("hello") {
            let mut chunk = [0; 1024];
            let read = timeout(LONG, tab.read(&mut chunk)).await.unwrap().unwrap();
            assert_ne!(read, 0, "the stream ended before the server stopped: {seen}");
            seen.push_str(&String::from_utf8_lossy(&chunk[..read]));
        }
        let mut request = open(port, "/slow").await;
        timeout(LONG, asked.notified()).await.unwrap();

        stop.notify_one();

        let ended = timeout(LONG, tab.read_to_end(&mut Vec::new())).await;
        ended.expect("the event stream keeps the server from stopping").unwrap();
        assert!(!server.is_finished(), "the other request was cut");
        finish.notify_one();
        let mut answer = String::new();
        timeout(LONG, request.read_to_string(&mut answer)).await.unwrap().unwrap();
        assert!(answer.ends_with("finished"), "{answer}");
        timeout(LONG, &mut server).await.expect("the server did not stop").unwrap().unwrap();
    }

    #[tokio::test]
    async fn events_are_stored_without_waiting_for_a_running_agent() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        db.call(crate::db::migrations::run_migrations).await.unwrap();
        let (emitter, persistence) = SSEEmitter::with_persistence(db.clone());
        // Every run keeps the emitter until its agent ends.
        let agents = emitter.clone();
        emitter.emit_log("task-1", "info", "the last words", None).await;
        drop(emitter);

        timeout(LONG, flush_events(persistence)).await.expect("waited for the agent");

        let stored = db
            .call(|conn| task_event_service::get_events_for_entity(conn, "task-1"))
            .await
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].data["message"], "the last words");
        drop(agents);
    }
}

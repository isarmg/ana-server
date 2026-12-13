//! One HTTP listener, a fixed media-server worker, and bounded draining.
use super::{
    ServerRuntime,
    http1::{
        AcceptBackoff, WriteIdleTimeout, accept_with_backoff, create_listener, log_connection_error,
    },
    wait_for_shutdown,
};
use crate::{
    database_definition::APPLICATION, platform::server_http::request_service, routes::AppState,
};
use axum::{Router, body::Body, extract::Request, response::Response};
use futures_util::{FutureExt, future::FusedFuture};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tower::{Service, ServiceExt};

#[derive(Clone, Copy, Debug)]
pub struct Http1Limits {
    pub max_connections: usize,
    pub header_read_timeout: Duration,
    pub max_buffer_bytes: usize,
    pub write_idle_timeout: Duration,
}
impl Default for Http1Limits {
    fn default() -> Self {
        Self {
            max_connections: 1024,
            header_read_timeout: Duration::from_secs(10),
            max_buffer_bytes: 64 * 1024,
            write_idle_timeout: Duration::from_secs(30),
        }
    }
}

/// Install before binding or constructing synchronous product state.
pub struct ProcessSignals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

impl ProcessSignals {
    pub fn install() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }
    pub async fn recv(&mut self) -> io::Result<&'static str> {
        tokio::select! {
            value = self.interrupt.recv() => value.map(|()| "SIGINT"),
            value = self.terminate.recv() => value.map(|()| "SIGTERM"),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "process signal stream closed"))
    }
}

pub(crate) struct HttpServer {
    listener: TcpListener,
    signals: ProcessSignals,
    limits: Http1Limits,
}

const GRACE: Duration = Duration::from_secs(30);
const FORCED_DRAIN: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("HTTP listener stopped unexpectedly")]
    ListenerStopped,
    #[error(
        "HTTP shutdown incomplete: {connections} active sockets, maintenance pending: {maintenance}"
    )]
    Incomplete {
        connections: usize,
        maintenance: bool,
    },
    #[error("HTTP server failed")]
    Io(#[from] io::Error),
}

impl HttpServer {
    pub(crate) fn bind(address: SocketAddr, signals: ProcessSignals) -> io::Result<Self> {
        Ok(Self {
            listener: create_listener(address)?,
            signals,
            limits: Http1Limits::default(),
        })
    }

    pub(crate) async fn serve(
        self,
        router: Router,
        runtime: ServerRuntime,
        state: AppState,
    ) -> anyhow::Result<()> {
        // Never print handler panic payloads: they may contain credentials.
        std::panic::set_hook(Box::new(|_| eprintln!("runtime panic; task terminated")));
        runtime.refresh(&state).await;
        self.run(router, runtime.clone(), runtime.maintenance(&state))
            .await?;
        Ok(())
    }

    async fn run(
        self,
        router: Router,
        runtime: ServerRuntime,
        worker: impl Future<Output = ()>,
    ) -> Result<(), Failure> {
        let Self {
            listener,
            limits,
            mut signals,
        } = self;
        let address = listener.local_addr()?.to_string();
        let mut requested = runtime.stop.subscribe();
        let stop = CancellationToken::new();
        if *requested.borrow() {
            stop.cancel();
        }
        let force = CancellationToken::new();
        let connections = TaskTracker::new();
        let slots = Arc::new(Semaphore::new(limits.max_connections));
        let mut accepting = {
            let service = request_service(router);
            let stop = stop.clone();
            let force = force.clone();
            let connections = connections.clone();
            let slots = slots.clone();
            tokio::spawn(async move {
                let mut backoff = AcceptBackoff::default();
                while let Some((socket, permit)) = accept_with_backoff(
                    &listener,
                    APPLICATION,
                    &address,
                    &stop,
                    &slots,
                    &mut backoff,
                )
                .await
                {
                    connections.spawn(serve_connection(
                        socket,
                        service.clone(),
                        limits,
                        stop.clone(),
                        force.clone(),
                        permit,
                    ));
                }
            })
            .fuse()
        };

        let worker = worker.fuse();
        tokio::pin!(worker);
        let outcome = tokio::select! {
            biased;
            signal=signals.recv()=>signal.map(drop).map_err(Failure::Io),
            ()=wait_for_shutdown(&mut requested)=>Ok(()),
            ()=&mut worker=>Ok(()),
            _=&mut accepting=>Err(Failure::ListenerStopped),
        };
        runtime.shutdown();
        tracing::info!(event = "common.runtime.shutdown_started");
        stop.cancel();
        if !accepting.is_terminated() {
            let _ = accepting.await;
        }
        connections.close();

        // Keep polling the same maintenance future while sockets drain:
        // cancelling and re-starting reconciliation could split a file commit.
        let drained = {
            let drain = async {
                tokio::join!(connections.wait(), async {
                    if !worker.is_terminated() {
                        (&mut worker).await;
                    }
                });
                // Upgraded streams retain their connection permit until the
                // underlying I/O ends, even after HTTP has stopped tracking it.
                let all = slots
                    .acquire_many(limits.max_connections as u32)
                    .await
                    .expect("socket budget remains open");
                drop(all);
            };
            tokio::pin!(drain);
            let clean = tokio::select! {
                ()=&mut drain=>true,
                _=tokio::time::sleep(GRACE)=>false,
                _=signals.recv()=>false,
            };
            if clean {
                true
            } else {
                force.cancel();
                tokio::select! {
                    ()=&mut drain=>true,
                    _=tokio::time::sleep(FORCED_DRAIN)=>false,
                    _=signals.recv()=>false,
                }
            }
        };
        if !drained {
            return Err(Failure::Incomplete {
                connections: limits.max_connections - slots.available_permits(),
                maintenance: !worker.is_terminated(),
            });
        }
        outcome
    }
}

async fn serve_connection<S>(
    socket: tokio::net::TcpStream,
    service: S,
    limits: Http1Limits,
    stop: CancellationToken,
    force: CancellationToken,
    permit: tokio::sync::OwnedSemaphorePermit,
) where
    S: Service<Request, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send,
{
    let seen = Arc::new(AtomicBool::new(false));
    let observed = seen.clone();
    let service = service_fn(move |request: hyper::Request<Incoming>| {
        observed.store(true, Ordering::Relaxed);
        let request = request.map(Body::new);
        service.clone().oneshot(request)
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(limits.header_read_timeout)
        .max_buf_size(limits.max_buffer_bytes);
    let connection = builder
        .serve_connection(
            TokioIo::new(
                WriteIdleTimeout::new(socket, limits.write_idle_timeout)
                    .with_permit(permit, force.clone()),
            ),
            service,
        )
        .with_upgrades();
    tokio::pin!(connection);
    let result = tokio::select! {
        _ = force.cancelled() => return,
        _ = stop.cancelled() => {
            connection.as_mut().graceful_shutdown();
            tokio::select! { _ = force.cancelled() => return, result = &mut connection => result }
        },
        result = &mut connection => result,
    };
    if let Err(error) = result {
        log_connection_error(APPLICATION, seen.load(Ordering::Relaxed), &error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn test_server() -> HttpServer {
        HttpServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            ProcessSignals::install().unwrap(),
        )
        .unwrap()
    }

    async fn launch(
        limits: Http1Limits,
        router: Router,
    ) -> (
        SocketAddr,
        ServerRuntime,
        tokio::task::JoinHandle<Result<(), Failure>>,
    ) {
        let mut server = test_server();
        server.limits = limits;
        let address = server.listener.local_addr().unwrap();
        let runtime = ServerRuntime::new();
        let handle = runtime.clone();
        let mut signal = handle.stop.subscribe();
        let worker = tokio::spawn(async move {
            server
                .run(router, handle, wait_for_shutdown(&mut signal))
                .await
        });
        (address, runtime, worker)
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_waits_for_current_pass_but_fails_if_it_never_finishes() {
        let runtime = ServerRuntime::new();
        runtime.shutdown();
        let result = test_server()
            .run(Router::new(), runtime, std::future::pending())
            .await;
        assert!(matches!(
            result,
            Err(Failure::Incomplete {
                connections: 0,
                maintenance: true
            })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn forced_socket_close_does_not_abort_a_running_reconciliation() {
        let runtime = ServerRuntime::new();
        runtime.shutdown();
        let done = Arc::new(AtomicBool::new(false));
        let work = async {
            tokio::time::sleep(GRACE + Duration::from_secs(1)).await;
            done.store(true, Ordering::Release);
        };
        test_server()
            .run(Router::new(), runtime, work)
            .await
            .unwrap();
        assert!(done.load(Ordering::Acquire));
    }

    async fn request(address: SocketAddr, bytes: &[u8]) -> Vec<u8> {
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream.write_all(bytes).await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
        response
    }

    #[tokio::test]
    async fn requests_have_correlation_without_peer_identity() {
        let app = Router::new().route(
            "/",
            get(|request: axum::extract::Request| async move {
                assert!(
                    request
                        .extensions()
                        .get::<axum::extract::ConnectInfo<SocketAddr>>()
                        .is_none()
                );
                request.headers()["x-request-id"]
                    .to_str()
                    .unwrap()
                    .to_owned()
            }),
        );
        let (address, handle, serving) = launch(
            Http1Limits {
                max_connections: 1,
                ..Default::default()
            },
            app,
        )
        .await;
        for _ in 0..2 {
            let response = request(address, b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Forwarded-For: 203.0.113.1\r\nX-Request-ID: socket-test\r\n\r\n").await;
            let response = String::from_utf8(response).unwrap();
            assert!(response.starts_with("HTTP/1.1 200"));
            assert!(response.contains("socket-test"));
            assert_eq!(response.matches("x-request-id:").count(), 1);
        }
        handle.shutdown();
        serving.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn response_body_retains_global_capacity_after_handler_returns() {
        let (body_release, body_waiter) = tokio::sync::oneshot::channel::<()>();
        let waiter = Arc::new(tokio::sync::Mutex::new(Some(body_waiter)));
        let app = Router::new()
            .route(
                "/hold",
                get(move || {
                    let waiter = waiter.clone();
                    async move {
                        let body = futures_util::stream::once(async move {
                            waiter.lock().await.take().unwrap().await.unwrap();
                            Ok::<_, Infallible>(axum::body::Bytes::from_static(b"done"))
                        });
                        Body::from_stream(body)
                    }
                }),
            )
            .route("/", get(|| async { "second" }));
        let (address, handle, serving) = launch(
            Http1Limits {
                max_connections: 1,
                ..Default::default()
            },
            app,
        )
        .await;
        let mut first = tokio::net::TcpStream::connect(address).await.unwrap();
        first
            .write_all(b"GET /hold HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(first.read_u8().await.unwrap());
        }
        let mut second = tokio::net::TcpStream::connect(address).await.unwrap();
        second
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(40), second.read_u8())
                .await
                .is_err()
        );
        body_release.send(()).unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), second.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert!(String::from_utf8(response).unwrap().contains("second"));
        handle.shutdown();
        serving.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn slow_request_headers_expire_on_real_socket() {
        let (address, handle, serving) = launch(
            Http1Limits {
                header_read_timeout: Duration::from_millis(40),
                ..Default::default()
            },
            Router::new(),
        )
        .await;
        let response = request(address, b"GET / HTTP/1.1\r\nHost:").await;
        assert!(response.is_empty() || response.starts_with(b"HTTP/1.1 408"));
        handle.shutdown();
        serving.await.unwrap().unwrap();
    }
}

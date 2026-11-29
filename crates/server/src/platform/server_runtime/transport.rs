use crate::platform::server_runtime::http1::{
    AcceptBackoff, WriteIdleTimeout, accept_with_backoff, create_listener, log_connection_error,
};
use crate::platform::server_runtime::{
    Error, LifecycleParticipant, ProcessSignals, ServerRuntime, ShutdownFailure, ShutdownLimits,
    ShutdownPhase, ShutdownReport, request_service, wait_for_shutdown,
};
use axum::{body::Body, extract::Request, response::Response};
use futures_util::{FutureExt, future::FusedFuture};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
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

pub struct HttpServer {
    listener: TcpListener,
    pub limits: Http1Limits,
    pub shutdown_limits: ShutdownLimits,
    pub signals: ProcessSignals,
    pub participant: Option<Arc<dyn LifecycleParticipant>>,
}
impl HttpServer {
    /// Bind before opening product state. Acceptance starts in `serve` once the runtime is ready.
    pub fn bind(address: SocketAddr, signals: ProcessSignals) -> std::io::Result<Self> {
        Ok(Self {
            listener: create_listener(address)?,
            signals,
            limits: Http1Limits::default(),
            shutdown_limits: ShutdownLimits::default(),
            participant: None,
        })
    }
}

impl ServerRuntime {
    /// The sole process HTTP entry point. The Tower service may wrap an Axum
    /// Router with a product-owned raw-URI validator, before routing happens.
    pub async fn serve<S>(self, mut server: HttpServer, service: S) -> Result<ShutdownReport, Error>
    where
        S: Service<Request, Response = Response, Error = Infallible>
            + Clone
            + Send
            + Sync
            + 'static,
        S::Future: Send,
    {
        let limits = server.limits;
        if limits.max_connections == 0
            || limits.max_connections > Semaphore::MAX_PERMITS
            || limits.max_connections > u32::MAX as usize
            || limits.max_buffer_bytes < 8192
            || limits.header_read_timeout.is_zero()
            || limits.write_idle_timeout.is_zero()
            || server.shutdown_limits.grace.is_zero()
            || server.shutdown_limits.forced.is_zero()
        {
            return Err(Error::InvalidLimits);
        }
        crate::platform::server_runtime::install_panic_hook();
        let handle = self.handle();
        let logging_service = self.service;
        let mut runtime_shutdown = handle.shutdown_signal();
        let stop = CancellationToken::new();
        if *runtime_shutdown.borrow() {
            stop.cancel();
        }
        let force = CancellationToken::new();
        let connections = TaskTracker::new();
        let slots = Arc::new(Semaphore::new(limits.max_connections));
        // Initial health checks precede the first accept; no partially ready
        // application is advertised during state recovery.
        self.refresh_health().await;
        let runtime = self.run_until_shutdown().fuse();
        tokio::pin!(runtime);
        let listener = server.listener;
        let label = listener.local_addr()?.to_string();
        let mut accepting = {
            let (stop, force, slots, connections, service) = (
                stop.clone(),
                force.clone(),
                slots.clone(),
                connections.clone(),
                request_service(service),
            );
            tokio::spawn(async move {
                let mut backoff = AcceptBackoff::default();
                while let Some((socket, permit)) = accept_with_backoff(
                    &listener,
                    logging_service,
                    &label,
                    &stop,
                    &slots,
                    &mut backoff,
                )
                .await
                {
                    let service = service.clone();
                    let (stop, force) = (stop.clone(), force.clone());
                    connections.spawn(async move {
                        serve_connection(
                            socket,
                            logging_service,
                            service,
                            limits,
                            stop,
                            force,
                            permit,
                        )
                        .await;
                    });
                }
            })
            .fuse()
        };
        let stopped = tokio::select! {
            biased;
            result = server.signals.recv() => result.map(drop).map_err(Error::from),
            () = wait_for_shutdown(&mut runtime_shutdown) => Ok(()),
            () = &mut runtime => Ok(()),
            _ = &mut accepting => Err(Error::ListenerStopped),
        };
        handle.shutdown();
        stop.cancel();
        if let Some(participant) = &server.participant {
            participant.quiesce();
        }
        if !accepting.is_terminated() {
            let _ = accepting.await;
        }
        connections.close();
        let phase = Arc::new(std::sync::Mutex::new(ShutdownPhase::DrainingRequests));
        let phase_worker = phase.clone();
        let participant = server.participant.clone();
        let drain = async {
            // A paused runtime health probe may itself hold a product request
            // admission guard. Poll its shutdown alongside request draining;
            // waiting for the product gate first would deadlock that probe.
            tokio::join!(
                async {
                    connections.wait().await;
                    if let Some(participant) = &participant {
                        participant.drain_requests().await;
                    }
                },
                async {
                    if !runtime.is_terminated() {
                        (&mut runtime).await;
                    }
                },
            );
            // All background and request producers have now ended; only then
            // is it safe to close durable commit registration.
            // Upgraded sockets also own connection capacity until their real
            // I/O object drops, not merely until the HTTP handshake returns.
            let all_sockets = slots
                .clone()
                .acquire_many_owned(limits.max_connections as u32)
                .await
                .expect("connection quota remains open");
            // This is a barrier, not an active connection. Release it before
            // commit draining so incomplete reports count real sockets only.
            drop(all_sockets);
            *phase_worker.lock().expect("phase lock") = ShutdownPhase::DrainingCommits;
            if let Some(participant) = &participant {
                participant.drain_commits().await;
            }
            *phase_worker.lock().expect("phase lock") = ShutdownPhase::ClosingState;
            if let Some(participant) = &participant {
                participant
                    .close_state()
                    .await
                    .map_err(|_| Error::StateCloseFailed)?;
            }
            Ok::<_, Error>(())
        };
        tokio::pin!(drain);
        let first = tokio::select! {
            result = &mut drain => Some(result),
            _ = tokio::time::sleep(server.shutdown_limits.grace) => None,
            _ = server.signals.recv() => None,
        };
        let clean = if let Some(result) = first {
            result?;
            true
        } else {
            *phase.lock().expect("phase lock") = ShutdownPhase::CancellingOrdinaryWork;
            force.cancel();
            if let Some(participant) = &server.participant {
                participant.cancel_ordinary_work();
            }
            tokio::select! {
                result = &mut drain => { result?; true },
                _ = tokio::time::sleep(server.shutdown_limits.forced) => false,
                _ = server.signals.recv() => false,
            }
        };
        let (ordinary, commits) = server
            .participant
            .as_ref()
            .map_or((0, 0), |p| p.active_tasks());
        let background = handle.background.len();
        let report = ShutdownReport {
            clean,
            phase: if clean {
                ShutdownPhase::Stopped
            } else {
                *phase.lock().expect("phase lock")
            },
            unfinished_connections: limits.max_connections - slots.available_permits(),
            unfinished_ordinary_work: ordinary + background,
            unfinished_commits: commits,
        };
        if !clean {
            return Err(Error::ShutdownIncomplete(ShutdownFailure {
                report,
                _retained: server.participant,
            }));
        }
        stopped?;
        if !handle.health().await.live {
            return Err(Error::CriticalTaskStopped);
        }
        Ok(report)
    }
}

async fn serve_connection<S>(
    socket: tokio::net::TcpStream,
    logging_service: &'static str,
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
        log_connection_error(logging_service, seen.load(Ordering::Relaxed), &error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn launch(
        limits: Http1Limits,
        router: Router,
    ) -> (
        SocketAddr,
        crate::platform::server_runtime::RuntimeHandle,
        tokio::task::JoinHandle<Result<ShutdownReport, Error>>,
    ) {
        let mut server = test_server();
        let address = server.listener.local_addr().unwrap();
        server.limits = limits;
        let runtime = ServerRuntime::builder("fixture").build().unwrap();
        let handle = runtime.handle();
        (address, handle, tokio::spawn(runtime.serve(server, router)))
    }

    fn test_server() -> HttpServer {
        HttpServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            ProcessSignals::install().unwrap(),
        )
        .unwrap()
    }

    struct ScopeParticipant(crate::platform::server_runtime::WorkScope);
    #[async_trait::async_trait]
    impl LifecycleParticipant for ScopeParticipant {
        fn quiesce(&self) {
            self.0.quiesce();
        }
        fn cancel_ordinary_work(&self) {
            self.0.cancel_ordinary_work();
        }
        fn active_tasks(&self) -> (usize, usize) {
            (self.0.work_tasks.len(), self.0.commit_tasks.len())
        }
        async fn drain_requests(&self) {
            self.0.drain_requests().await;
        }
        async fn drain_commits(&self) {
            self.0.drain_commits().await;
        }
        async fn close_state(&self) -> Result<(), String> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_polls_a_paused_health_probe_while_draining_product_requests() {
        use crate::platform::server_runtime::HEALTH_REFRESH_INTERVAL;
        use futures_util::poll;
        use std::sync::atomic::AtomicUsize;
        use tokio::sync::Notify;

        let scope = crate::platform::server_runtime::WorkScope::new();
        let checking = scope.clone();
        let probes = Arc::new(AtomicUsize::new(0));
        let calls = probes.clone();
        let release_initial = Arc::new(Notify::new());
        let initial = release_initial.clone();
        let runtime = ServerRuntime::builder("fixture")
            .register_health_check(
                "scoped",
                crate::platform::server_runtime::health_check(move || {
                    let scope = checking.clone();
                    let calls = calls.clone();
                    let initial = initial.clone();
                    async move {
                        let Some(_request) = scope.enter_request().await else {
                            return false;
                        };
                        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                            initial.notified().await;
                        } else {
                            scope.shutdown.cancelled().await;
                        }
                        true
                    }
                }),
            )
            .build()
            .unwrap();
        let handle = runtime.handle();
        let mut server = test_server();
        server.participant = Some(Arc::new(ScopeParticipant(scope)));
        server.shutdown_limits = ShutdownLimits {
            grace: Duration::from_secs(1),
            forced: Duration::from_secs(1),
        };
        let serving = runtime.serve(server, Router::new());
        tokio::pin!(serving);
        assert!(poll!(&mut serving).is_pending());
        assert_eq!(probes.load(Ordering::SeqCst), 1);
        assert!(!handle.health().await.ready);

        release_initial.notify_one();
        assert!(poll!(&mut serving).is_pending());
        assert!(handle.health().await.ready);
        tokio::time::advance(HEALTH_REFRESH_INTERVAL - Duration::from_millis(1)).await;
        assert!(poll!(&mut serving).is_pending());
        assert_eq!(probes.load(Ordering::SeqCst), 1);

        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(poll!(&mut serving).is_pending());
        assert_eq!(probes.load(Ordering::SeqCst), 2);
        assert!(handle.health().await.ready);
        handle.shutdown();
        assert!(!handle.health().await.ready);
        let report = tokio::time::timeout(Duration::from_secs(1), serving)
            .await
            .expect("paused runtime probe deadlocked product admission drain")
            .unwrap();
        assert!(report.clean);
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_commit_report_does_not_count_the_socket_drain_barrier() {
        let scope = crate::platform::server_runtime::WorkScope::new();
        let (release, blocked) = tokio::sync::oneshot::channel::<()>();
        scope.commit_tasks.spawn(async move {
            let _ = blocked.await;
        });
        let runtime = ServerRuntime::builder("fixture").build().unwrap();
        runtime.handle().shutdown();
        let mut server = test_server();
        server.participant = Some(Arc::new(ScopeParticipant(scope.clone())));
        let Err(Error::ShutdownIncomplete(failure)) = runtime.serve(server, Router::new()).await
        else {
            panic!("stalled commit must fail shutdown");
        };
        assert_eq!(failure.report.unfinished_connections, 0);
        assert_eq!(failure.report.unfinished_commits, 1);
        release.send(()).unwrap();
        scope.commit_tasks.wait().await;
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
        assert!(serving.await.unwrap().unwrap().clean);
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
        assert!(serving.await.unwrap().unwrap().clean);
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
        assert!(serving.await.unwrap().unwrap().clean);
    }
}

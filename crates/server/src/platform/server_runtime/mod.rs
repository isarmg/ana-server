//! Ana accepts HTTP only once the media and SQLite recovery passes complete.
//! The two readiness probes run concurrently; a running reconciliation is
//! allowed to reach a safe boundary on SIGINT or SIGTERM.
mod http1;
mod transport;
use crate::{database, routes::AppState, upload_commit};
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header::CACHE_CONTROL},
    response::IntoResponse,
    routing::get,
};
use futures_util::FutureExt;
use std::{
    panic::AssertUnwindSafe,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;
pub(crate) use transport::{HttpServer, ProcessSignals};

const PROBE_INTERVAL: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const RECONCILIATION_INTERVAL: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub(crate) struct ServerRuntime {
    probes_ok: Arc<AtomicBool>,
    stop: watch::Sender<bool>,
}

impl ServerRuntime {
    pub(crate) fn new() -> Self {
        Self {
            probes_ok: Arc::new(AtomicBool::new(false)),
            stop: watch::channel(false).0,
        }
    }

    fn shutdown(&self) {
        self.stop.send_replace(true);
    }

    fn ready(&self) -> bool {
        self.probes_ok.load(Ordering::Acquire) && !*self.stop.borrow()
    }

    pub(crate) async fn refresh(&self, state: &AppState) {
        let (db, media) = tokio::join!(
            probe(database::ready(&state.pool)),
            probe(async {
                let storage = state.storage.clone();
                tokio::task::spawn_blocking(move || storage.check_readiness().is_ok())
                    .await
                    .unwrap_or(false)
            })
        );
        self.probes_ok.store(db && media, Ordering::Release);
    }

    async fn maintenance(&self, state: &AppState) {
        let mut stop = self.stop.subscribe();
        let health = async {
            let mut ticks = tokio::time::interval_at(
                tokio::time::Instant::now() + PROBE_INTERVAL,
                PROBE_INTERVAL,
            );
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _=wait_for_shutdown(&mut stop)=>break,
                    _=ticks.tick()=>self.refresh(state).await,
                }
            }
        };
        let scans = async {
            // Phase errors already log and retry. A panicking scan should
            // neither kill HTTP nor conceal that the worker has stopped.
            let scan = upload_commit::reconcile_periodically(
                state,
                self.stop.subscribe(),
                RECONCILIATION_INTERVAL,
            );
            if AssertUnwindSafe(scan).catch_unwind().await.is_err() {
                tracing::error!(event = "ana-server.upload.reconciliation_stopped");
            }
        };
        tokio::join!(health, scans);
    }

    pub(crate) fn health_routes(&self) -> Router {
        Router::new()
            .route(
                "/healthz",
                get(|| async { (StatusCode::NO_CONTENT, [(CACHE_CONTROL, "no-store")]) }),
            )
            .route("/readyz", get(readiness))
            .with_state(self.clone())
    }
}

async fn probe(check: impl Future<Output = bool>) -> bool {
    matches!(
        tokio::time::timeout(PROBE_TIMEOUT, AssertUnwindSafe(check).catch_unwind()).await,
        Ok(Ok(true))
    )
}

pub(crate) async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stopping| *stopping).await;
}

async fn readiness(State(runtime): State<ServerRuntime>) -> impl IntoResponse {
    let ready = runtime.ready();
    (
        if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        [(CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({"ready":ready})),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Request;
    use tower::ServiceExt;

    #[tokio::test(start_paused = true)]
    async fn probes_are_bounded_and_fail_closed() {
        assert!(!probe(std::future::pending()).await);
        assert!(!probe(async { panic!("probe failed") }).await);
        assert!(!probe(async { false }).await);
        assert!(probe(async { true }).await);
    }
    #[tokio::test]
    async fn readiness_requires_both_real_media_and_database_and_stops_immediately() {
        let root = tempfile::tempdir().unwrap();
        let (state, pool) = crate::database_tests::test_state(
            &root.path().join("ana-server.sqlite3"),
            &root.path().join("media"),
        )
        .await;
        let runtime = ServerRuntime::new();
        assert!(!runtime.ready());
        runtime.refresh(&state).await;
        assert!(runtime.ready());
        pool.close().await;
        runtime.refresh(&state).await;
        assert!(!runtime.ready());
        runtime.probes_ok.store(true, Ordering::Release);
        runtime.shutdown();
        assert!(!runtime.ready());
        tokio::time::timeout(Duration::from_secs(1), runtime.maintenance(&state))
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn diagnostics_are_absent_for_both_anonymous_and_authenticated_requests() {
        use crate::platform::admin_core::AdministratorService;
        use axum::{body::Body, http::header};
        let store = crate::platform::testkit::administrator_fixture(
            "admin@example.test",
            "correct-horse-battery",
        )
        .await;
        let runtime = ServerRuntime::new();
        runtime.probes_ok.store(true, Ordering::Release);
        let app = runtime
            .health_routes()
            .merge(crate::platform::admin_axum::administrator_router(
                crate::platform::admin_auth::AdministratorOriginMode::LoopbackDevelopmentHttp,
                Arc::new(AdministratorService::new(store)),
            ));
        let live = app
            .clone()
            .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(live.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            live.headers()[axum::http::header::CACHE_CONTROL],
            "no-store"
        );
        assert!(
            axum::body::to_bytes(live.into_body(), 8192)
                .await
                .unwrap()
                .is_empty()
        );
        let ready = app
            .clone()
            .oneshot(Request::get("/readyz").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            ready.headers()[axum::http::header::CACHE_CONTROL],
            "no-store"
        );
        let bytes = axum::body::to_bytes(ready.into_body(), 8192).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({"ready": true})
        );
        let anonymous = app
            .clone()
            .oneshot(
                Request::get("/api/v1/platform/diagnostics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::NOT_FOUND);
        let login = Request::post(crate::platform::contracts::ADMIN_LOGIN_PATH)
            .header(header::HOST, "127.0.0.1")
            .header(header::ORIGIN, "http://127.0.0.1")
            .header("sec-fetch-site", "same-origin")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"username":"admin@example.test","password":"correct-horse-battery"}"#,
            ))
            .unwrap();
        let response = app.clone().oneshot(login).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let diagnostic = app
            .oneshot(
                Request::get("/api/v1/platform/diagnostics")
                    .header(header::COOKIE, cookie)
                    .header("x-request-id", "diag-123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(diagnostic.status(), StatusCode::NOT_FOUND);
    }
}

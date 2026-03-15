//! Tower middleware: request-id injection and structured access logging.
//!
//! Each request receives a unique `X-Request-Id` header (UUID v4) that is
//! propagated to the response and included in every log line.  After the
//! inner handler returns, the elapsed time, client IP, User-Agent, method,
//! path and status code are logged at INFO level.

use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
    time::Instant,
};

use axum::http::{HeaderName, HeaderValue, Request, Response};
use tower::{Layer, Service};
use uuid::Uuid;

// ─────────────────────────────────────────────────────────────────────────────

/// Layer that wraps every request with request-id and access logging.
///
/// If `slow_request_ms > 0`, requests exceeding that threshold are also
/// logged at WARN level to surface performance bottlenecks.
#[derive(Clone)]
pub struct AccessLogLayer {
    pub slow_request_ms: u64,
}

impl AccessLogLayer {
    pub fn new(slow_request_ms: u64) -> Self {
        Self { slow_request_ms }
    }
}

impl Default for AccessLogLayer {
    fn default() -> Self {
        Self { slow_request_ms: 5000 }
    }
}

impl<S> Layer<S> for AccessLogLayer {
    type Service = AccessLogService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        AccessLogService { inner, slow_request_ms: self.slow_request_ms }
    }
}

// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct AccessLogService<S> {
    inner: S,
    slow_request_ms: u64,
}

impl<S, ReqBody, ResBody> Service<Request<ReqBody>> for AccessLogService<S>
where
    S: Service<Request<ReqBody>, Response = Response<ResBody>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    ReqBody: Send + 'static,
    ResBody: Send + 'static,
{
    type Response = S::Response;
    type Error    = S::Error;
    type Future   = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request<ReqBody>) -> Self::Future {
        // ── Capture metadata before consuming the request ────────────────────
        let request_id = Uuid::new_v4().to_string();
        let method     = req.method().to_string();
        let path       = req.uri().path_and_query()
            .map(|p| p.to_string())
            .unwrap_or_default();
        let ua = req
            .headers()
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-")
            .to_string();
        let client_ip = req
            .headers()
            .get("x-forwarded-for")
            .or_else(|| req.headers().get("x-real-ip"))
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-")
            .to_string();

        // Inject X-Request-Id into the request so handlers can read it.
        req.headers_mut().insert(
            HeaderName::from_static("x-request-id"),
            HeaderValue::from_str(&request_id).unwrap(),
        );

        let rid   = request_id.clone();
        let start = Instant::now();
        let fut   = self.inner.call(req);
        let slow_ms = self.slow_request_ms;

        Box::pin(async move {
            let mut resp  = fut.await?;
            let elapsed   = start.elapsed().as_millis();
            let status    = resp.status().as_u16();

            // Propagate X-Request-Id in the response.
            resp.headers_mut().insert(
                HeaderName::from_static("x-request-id"),
                HeaderValue::from_str(&rid).unwrap(),
            );

            tracing::info!(
                request_id = %rid,
                method     = %method,
                path       = %path,
                status     = status,
                elapsed_ms = elapsed,
                client_ip  = %client_ip,
                user_agent = %ua,
                "access"
            );

            if slow_ms > 0 && elapsed as u64 > slow_ms {
                tracing::warn!(
                    request_id = %rid,
                    method     = %method,
                    path       = %path,
                    status     = status,
                    elapsed_ms = elapsed,
                    threshold_ms = slow_ms,
                    "slow request"
                );
            }

            Ok(resp)
        })
    }
}

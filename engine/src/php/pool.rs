//! Bounded PHP backend: at most `max_in_flight` FastCGI requests at once, whole request under one deadline.
use super::{
    fastcgi, PhpBackend, PhpBody, PhpError, PhpFuture, PhpRequest, PhpStreamFuture,
    PhpStreamResponse,
};
use crate::config::FastCgiEndpoint;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::time::Instant;

pub struct FastCgiPool {
    endpoint: FastCgiEndpoint,
    permits: Arc<Semaphore>,
    timeout: Duration,
    max_response_bytes: usize,
}

impl FastCgiPool {
    /// `max_in_flight` should equal the worker count (0 is treated as 1).
    pub fn new(
        endpoint: FastCgiEndpoint,
        max_in_flight: usize,
        timeout: Duration,
        max_response_bytes: usize,
    ) -> Self {
        Self {
            endpoint,
            permits: Arc::new(Semaphore::new(max_in_flight.max(1))),
            timeout,
            max_response_bytes,
        }
    }

    pub fn endpoint(&self) -> &FastCgiEndpoint {
        &self.endpoint
    }

    /// Shared absolute deadline also works when an outer platform-specific worker selector
    /// has already consumed time waiting for a slot.
    pub async fn handle_stream_until(
        &self,
        request: PhpRequest,
        deadline: Instant,
    ) -> Result<PhpStreamResponse, PhpError> {
        let begin = Instant::now();
        let permit = tokio::time::timeout_at(deadline, self.permits.clone().acquire_owned())
            .await
            .map_err(|_| PhpError::Timeout)?
            .map_err(|_| PhpError::Unavailable("pool closed".into()))?;
        let queued = begin.elapsed();
        if queued >= Duration::from_millis(50) {
            eprintln!("AWS-ENGINE PHP queue wait {} ms", queued.as_millis());
        }
        let head = request.method.eq_ignore_ascii_case("HEAD");
        let mut response = fastcgi::send_request_stream(
            self.endpoint.clone(),
            request,
            self.max_response_bytes,
            deadline,
            Arc::new(permit),
        )
        .await?;
        // Hyper suppresses HEAD, 204 and 304 response bodies. Finish the FastCGI
        // transaction normally instead of aborting the PHP script prematurely, but
        // discard each chunk rather than buffering it. Compute HEAD metadata ourselves.
        if head || matches!(response.status, 204 | 304) {
            let mut length = 0u64;
            while let Some(chunk) = std::future::poll_fn(|cx| response.body.poll_chunk(cx)).await {
                length += chunk?.len() as u64;
            }
            response.body = PhpBody::full(bytes::Bytes::new());
            if head {
                response.head_content_length = Some(length);
            }
        }
        Ok(response)
    }

    /// Free worker slots right now (diagnostics/tests).
    pub fn available(&self) -> usize {
        self.permits.available_permits()
    }
}

impl PhpBackend for FastCgiPool {
    fn handle_stream(&self, request: PhpRequest) -> PhpStreamFuture<'_> {
        Box::pin(self.handle_stream_until(request, Instant::now() + self.timeout))
    }

    fn handle(&self, request: PhpRequest) -> PhpFuture<'_> {
        Box::pin(async move {
            // Queue wait + PHP run share one deadline -> 504 when it expires.
            let work = async {
                let _permit = self
                    .permits
                    .acquire()
                    .await
                    .map_err(|_| PhpError::Unavailable("pool closed".into()))?;
                fastcgi::send_request(&self.endpoint, &request, self.max_response_bytes).await
            };
            tokio::time::timeout(self.timeout, work)
                .await
                .map_err(|_| PhpError::Timeout)?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn request() -> PhpRequest {
        PhpRequest {
            method: "GET".into(),
            request_uri: "/a.php".into(),
            query: String::new(),
            script_name: "/a.php".into(),
            script_filename: "/site/a.php".into(),
            document_root: "/site".into(),
            headers: vec![],
            remote: "127.0.0.1:1".parse().unwrap(),
            local: "127.0.0.1:2".parse().unwrap(),
            body: Bytes::new(),
        }
    }

    const REPLY: &[u8] = &[
        1, 6, 0, 1, 0, 6, 2, 0, b'\r', b'\n', b'\r', b'\n', b'o', b'k', 0, 0, // STDOUT
        1, 3, 0, 1, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // END_REQUEST
    ];

    /// Fake worker that answers after `delay` and records peak concurrency.
    async fn slow_server(delay: Duration) -> (FastCgiEndpoint, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let peak_out = peak.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (active, peak) = (active.clone(), peak.clone());
                tokio::spawn(async move {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    let mut buf = [0u8; 4096];
                    let mut got = Vec::new();
                    while !got.ends_with(&[1, 5, 0, 1, 0, 0, 0, 0]) {
                        let n = sock.read(&mut buf).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        got.extend_from_slice(&buf[..n]);
                    }
                    tokio::time::sleep(delay).await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    let _ = sock.write_all(REPLY).await;
                });
            }
        });
        (FastCgiEndpoint::Tcp(addr), peak_out)
    }

    #[tokio::test]
    async fn limits_concurrency() {
        let (endpoint, peak) = slow_server(Duration::from_millis(100)).await;
        let pool = Arc::new(FastCgiPool::new(endpoint, 2, Duration::from_secs(5), 1024));
        let tasks: Vec<_> = (0..6)
            .map(|_| {
                let pool = pool.clone();
                tokio::spawn(async move { pool.handle(request()).await })
            })
            .collect();
        for t in tasks {
            assert_eq!(t.await.unwrap().unwrap().body.as_ref(), b"ok");
        }
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        assert_eq!(pool.available(), 2);
    }

    #[tokio::test]
    async fn streaming_lease_stays_held_until_body_is_consumed() {
        let (endpoint, _) = slow_server(Duration::from_millis(10)).await;
        let pool = FastCgiPool::new(endpoint, 1, Duration::from_secs(5), 1024);
        let mut first = pool
            .handle_stream(request())
            .await
            .expect("first response");
        assert_eq!(pool.available(), 0);
        let mut second = pool.handle_stream(request());
        // Even after the worker has sent a small complete response, an unconsumed
        // stream still owns the admission lease.
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut second)
            .await
            .is_err());
        let mut data = Vec::new();
        while let Some(chunk) = std::future::poll_fn(|cx| first.body.poll_chunk(cx)).await {
            data.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(data, b"ok");
        let mut second = second.await.expect("second response");
        while let Some(chunk) = std::future::poll_fn(|cx| second.body.poll_chunk(cx)).await {
            chunk.unwrap();
        }
        assert_eq!(pool.available(), 1);
    }

    #[tokio::test]
    async fn head_drains_without_buffering_and_releases_worker() {
        let (endpoint, _) = slow_server(Duration::from_millis(10)).await;
        let pool = FastCgiPool::new(endpoint, 1, Duration::from_secs(5), 1024);
        let mut req = request();
        req.method = "HEAD".into();
        let response = pool.handle_stream(req).await.expect("HEAD response");
        assert!(response.body.is_end_stream());
        assert_eq!(response.head_content_length, Some(2));
        assert_eq!(pool.available(), 1);
    }

    #[tokio::test]
    async fn deadline_gives_timeout_and_releases_permit() {
        let (endpoint, _) = slow_server(Duration::from_secs(5)).await;
        let pool = FastCgiPool::new(endpoint, 1, Duration::from_millis(100), 1024);
        assert!(matches!(
            pool.handle(request()).await,
            Err(PhpError::Timeout)
        ));
        assert_eq!(pool.available(), 1);
    }

    #[tokio::test]
    async fn unreachable_worker_is_unavailable() {
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        // Windows reddedilen bağlantıyı ~2 sn yeniden dener; süre ona göre uzun tutulur.
        let pool = FastCgiPool::new(FastCgiEndpoint::Tcp(addr), 0, Duration::from_secs(10), 10);
        assert!(matches!(
            pool.handle(request()).await,
            Err(PhpError::Unavailable(_))
        ));
    }
}

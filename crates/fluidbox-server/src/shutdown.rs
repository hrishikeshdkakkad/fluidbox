use axum::Router;
use std::future::{Future, IntoFuture};
use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::{net::TcpListener, sync::watch};

pub(crate) const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

/// A receiver lives for the lifetime of each finalization driver. Closing
/// admission and waiting for receivers gives passive probes time to hand
/// back their DB claims. Active collector/termination calls are never
/// cancelled by this path and keep the normal crash-recovery fence.
pub(crate) struct FinalizerDrain(watch::Sender<bool>);

impl FinalizerDrain {
    pub(crate) fn new() -> Self {
        Self(watch::channel(false).0)
    }

    pub(crate) fn enter(&self) -> Option<watch::Receiver<bool>> {
        let receiver = self.0.subscribe();
        if *receiver.borrow() {
            return None;
        }
        Some(receiver)
    }

    pub(crate) async fn stopping(&self) {
        stop_accepting(self.0.subscribe()).await;
    }

    pub(crate) async fn finish(&self) {
        self.0.send_replace(true);
        if tokio::time::timeout(Duration::from_secs(2), self.0.closed())
            .await
            .is_err()
        {
            tracing::warn!(
                "finalization still active at shutdown, retaining durable claims for recovery"
            );
        }
    }
}

pub(crate) struct Signals {
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
}

impl Signals {
    pub(crate) fn register() -> io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Ok(Self {
                terminate: signal(SignalKind::terminate())?,
                interrupt: signal(SignalKind::interrupt())?,
            })
        }
        #[cfg(not(unix))]
        Ok(Self {})
    }

    pub(crate) async fn wait(self) -> io::Result<&'static str> {
        #[cfg(unix)]
        {
            let Self {
                mut terminate,
                mut interrupt,
            } = self;
            tokio::select! {
                signal = terminate.recv() => signal.map(|()| "SIGTERM"),
                signal = interrupt.recv() => signal.map(|()| "SIGINT"),
            }
            .ok_or_else(|| io::Error::other("shutdown signal stream closed"))
        }
        #[cfg(not(unix))]
        {
            tokio::signal::ctrl_c().await?;
            Ok("Ctrl-C")
        }
    }
}

async fn stop_accepting(mut shutdown: watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stop| *stop).await;
}

async fn serve_plane(
    (listener, app): (TcpListener, Router),
    shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(stop_accepting(shutdown))
    .into_future()
    .await
}

pub(crate) async fn serve(
    public: (TcpListener, Router),
    internal: (TcpListener, Router),
    signal: impl Future<Output = io::Result<&'static str>>,
    deadline: Duration,
) -> io::Result<()> {
    let (shutdown, receiver) = watch::channel(false);
    let public = serve_plane(public, receiver.clone());
    let internal = serve_plane(internal, receiver);
    tokio::pin!(public, internal);

    let received = tokio::select! {
        // Before shutdown, an exiting listener is fatal even if it returns Ok.
        biased;
        result = &mut public => return result.and(Err(io::Error::other("public listener exited unexpectedly"))),
        result = &mut internal => return result.and(Err(io::Error::other("internal listener exited unexpectedly"))),
        received = signal => received?,
    };
    tracing::info!(signal = received, "draining HTTP listeners");
    shutdown.send_replace(true);

    // Keep the Tokio runtime alive so in-flight handlers and the durable
    // approval/finalization workers can make progress. Axum stops accepting
    // new connections. At the limit the process exits and drops remaining SSE
    // and permission connections; pending approvals remain available to retry.
    let drain = async { tokio::try_join!(public, internal).map(|_| ()) };
    match tokio::time::timeout(deadline, drain).await {
        Ok(result) => result,
        Err(_) => {
            tracing::warn!(
                drain_seconds = deadline.as_secs(),
                "HTTP drain deadline elapsed; closing remaining connections"
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{response::sse::Event, response::Sse, routing::get};
    use std::convert::Infallible;
    use tokio::{net::TcpStream, sync::Notify};

    async fn listener() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").await.unwrap()
    }

    #[tokio::test]
    async fn drain_waits_for_driver_handoff_and_closes_new_admission() {
        let drain = std::sync::Arc::new(FinalizerDrain::new());
        let driver = drain.enter().unwrap();
        let other = drain.clone();
        let finish = tokio::spawn(async move { other.finish().await });
        drain.stopping().await;
        assert!(drain.enter().is_none());
        assert!(!finish.is_finished());
        drop(driver);
        tokio::time::timeout(Duration::from_secs(1), finish)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn both_listeners_stop_accepting_and_finish_in_flight_http() {
        let entered = std::sync::Arc::new(Notify::new());
        let release = watch::channel(false);
        let app = Router::new().route(
            "/",
            get({
                let entered = entered.clone();
                let receiver = release.1;
                move |axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<SocketAddr>| {
                    let entered = entered.clone();
                    let receiver = receiver.clone();
                    async move {
                        assert!(peer.ip().is_loopback() && peer.port() != 0);
                        entered.notify_one();
                        stop_accepting(receiver).await;
                        "drained"
                    }
                }
            }),
        );
        let public = listener().await;
        let internal = listener().await;
        let addresses = [public.local_addr().unwrap(), internal.local_addr().unwrap()];
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(serve(
            (public, app.clone()),
            (internal, app),
            async {
                signal_rx.await.unwrap();
                Ok("test")
            },
            Duration::from_secs(5),
        ));
        let request = |addr| async move {
            reqwest::get(format!("http://{addr}/"))
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        };
        let public_request = tokio::spawn(request(addresses[0]));
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        let internal_request = tokio::spawn(request(addresses[1]));
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        signal_tx.send(()).unwrap();
        for addr in addresses {
            tokio::time::timeout(Duration::from_secs(3), async {
                while TcpStream::connect(addr).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
        assert!(!server.is_finished());
        release.0.send_replace(true);
        assert_eq!(public_request.await.unwrap(), "drained");
        assert_eq!(internal_request.await.unwrap(), "drained");
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn open_sse_cannot_hold_the_process_past_the_drain_deadline() {
        let app = Router::new().route(
            "/",
            get(|| async { Sse::new(futures::stream::pending::<Result<Event, Infallible>>()) }),
        );
        let public = listener().await;
        let address = public.local_addr().unwrap();
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(serve(
            (public, app),
            (listener().await, Router::new()),
            async {
                signal_rx.await.unwrap();
                Ok("test")
            },
            Duration::from_millis(100),
        ));
        let open_stream = reqwest::get(format!("http://{address}/")).await.unwrap();
        assert_eq!(open_stream.headers()["content-type"], "text/event-stream");
        signal_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drop(open_stream);
    }
}

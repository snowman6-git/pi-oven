//! Dual HTTP/2 (`h2c` prior-knowledge) and HTTP/1.1 TCP server with RFC 8441 Extended CONNECT
//! (HTTP/2 WebSocket), HTTP/2 keep-alive pings, adaptive flow control, `TCP_NODELAY`, and graceful shutdown.

use axum::{body::Body, extract::ConnectInfo, Router};
use hyper::{body::Incoming, service::service_fn, Request};
use hyper_util::{
    rt::{TokioExecutor, TokioIo, TokioTimer},
    server::conn::auto::Builder,
};
use std::{pin::pin, time::Duration};
use tokio::{net::TcpListener, sync::watch};
use tower::ServiceExt;

const H2_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);
const H2_KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(20);

fn is_transient_accept_error(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
    )
}

pub async fn serve(
    listener: TcpListener,
    router: Router,
    mut shutdown_rx: watch::Receiver<bool>,
) -> std::io::Result<()> {
    let (signal_tx, signal_rx) = watch::channel(());
    tokio::spawn(async move {
        while !*shutdown_rx.borrow() {
            if shutdown_rx.changed().await.is_err() {
                break;
            }
        }
        drop(signal_rx);
    });

    let (close_tx, close_rx) = watch::channel(());

    loop {
        let accepted = tokio::select! {
            res = listener.accept() => res,
            _ = signal_tx.closed() => break,
        };
        let (stream, remote_addr) = match accepted {
            Ok(pair) => pair,
            Err(e) if is_transient_accept_error(&e) => continue,
            Err(e) => {
                tracing::warn!("tcp accept error: {e}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);

        let router = router.clone();
        let signal_tx = signal_tx.clone();
        let close_rx = close_rx.clone();

        tokio::spawn(async move {
            let io = TokioIo::new(stream);
            let service = service_fn(move |mut req: Request<Incoming>| {
                let svc = router.clone();
                async move {
                    req.extensions_mut().insert(ConnectInfo(remote_addr));
                    let req = req.map(Body::new);
                    svc.oneshot(req).await
                }
            });

            let mut builder = Builder::new(TokioExecutor::new());
            builder.http1().keep_alive(true).timer(TokioTimer::new());
            builder
                .http2()
                .enable_connect_protocol()
                .adaptive_window(true)
                .keep_alive_interval(H2_KEEPALIVE_INTERVAL)
                .keep_alive_timeout(H2_KEEPALIVE_TIMEOUT)
                .timer(TokioTimer::new());

            let mut conn = pin!(builder.serve_connection_with_upgrades(io, service));
            let mut closed = pin!(signal_tx.closed());

            tokio::select! {
                res = conn.as_mut() => {
                    if let Err(err) = res {
                        tracing::trace!("connection {remote_addr} ended: {err:#}");
                    }
                }
                _ = &mut closed => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.as_mut().await;
                }
            }

            drop(close_rx);
        });
    }

    drop(close_rx);
    drop(listener);
    close_tx.closed().await;
    Ok(())
}

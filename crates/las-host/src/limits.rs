use axum_server::accept::Accept;
use std::{
    future::Future,
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{OwnedSemaphorePermit, Semaphore},
};

#[derive(Clone)]
pub(crate) struct LimitedAcceptor<A> {
    inner: A,
    connections: Arc<Semaphore>,
}
impl<A> LimitedAcceptor<A> {
    pub fn new(inner: A, maximum: usize) -> Self {
        Self {
            inner,
            connections: Arc::new(Semaphore::new(maximum)),
        }
    }
}
pub(crate) struct GuardedIo<T> {
    inner: T,
    _permit: OwnedSemaphorePermit,
}
type AcceptFuture<I, S> = Pin<Box<dyn Future<Output = io::Result<(GuardedIo<I>, S)>> + Send>>;
impl<A, I, S> Accept<I, S> for LimitedAcceptor<A>
where
    A: Accept<I, S> + Clone + Send + 'static,
    A::Stream: Send + 'static,
    A::Service: Send + 'static,
    A::Future: Send,
    I: Send + 'static,
    S: Send + 'static,
{
    type Stream = GuardedIo<A::Stream>;
    type Service = A::Service;
    type Future = AcceptFuture<A::Stream, A::Service>;
    fn accept(&self, stream: I, service: S) -> Self::Future {
        let permit = self.connections.clone().try_acquire_owned();
        let inner = self.inner.clone();
        Box::pin(async move {
            let permit = permit.map_err(|_| {
                io::Error::new(io::ErrorKind::ConnectionRefused, "connection limit")
            })?;
            let (stream, service) = inner.accept(stream, service).await?;
            Ok((
                GuardedIo {
                    inner: stream,
                    _permit: permit,
                },
                service,
            ))
        })
    }
}
impl<T: AsyncRead + Unpin> AsyncRead for GuardedIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buffer)
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for GuardedIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buffer)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn permit_lives_for_entire_connection_and_rejects_excess_before_handshake() {
        let acceptor = LimitedAcceptor::new(axum_server::accept::DefaultAcceptor::new(), 1);
        let (stream, ()) = acceptor.accept((), ()).await.unwrap();
        assert!(acceptor.accept((), ()).await.is_err());
        drop(stream);
        assert!(acceptor.accept((), ()).await.is_ok());
    }
}

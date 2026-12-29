//! Reconnect services when they fail.
//!
//! Reconnect takes some [`MakeService`] and transforms it into a
//! [`Service`]. It then attempts to lazily connect and
//! reconnect on failure. The `Reconnect` service becomes unavailable
//! when the inner `MakeService::poll_ready` returns an error. When the
//! connection future returned from `MakeService::call` fails this will be
//! returned in the next call to `Reconnect::call`. This allows the user to
//! call the service again even if the inner `MakeService` was unable to
//! connect on the last call.
//!
//! [`MakeService`]: crate::make::MakeService
//! [`Service`]: crate::Service

mod future;

pub use future::ResponseFuture;

use crate::make::MakeService;
use std::fmt;
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use tower_service::Service;
use tracing::trace;

/// Reconnect to failed services.
pub struct Reconnect<M, Target>
where
    M: Service<Target>,
{
    mk_service: M,
    state: State<M::Future, M::Response>,
    target: Target,
    error: Option<M::Error>,
}

#[derive(Debug)]
enum State<F, S> {
    Idle,
    Connecting(F),
    Connected(S),
}

impl<M, Target> Reconnect<M, Target>
where
    M: Service<Target>,
{
    /// Lazily connect and reconnect to a [`Service`].
    pub const fn new(mk_service: M, target: Target) -> Self {
        Reconnect {
            mk_service,
            state: State::Idle,
            target,
            error: None,
        }
    }

    /// Reconnect to a already connected [`Service`].
    pub const fn with_connection(init_conn: M::Response, mk_service: M, target: Target) -> Self {
        Reconnect {
            mk_service,
            state: State::Connected(init_conn),
            target,
            error: None,
        }
    }
}

impl<M, Target, S, Request> Service<Request> for Reconnect<M, Target>
where
    M: Service<Target, Response = S>,
    S: Service<Request>,
    M::Future: Unpin,
    crate::BoxError: From<M::Error> + From<S::Error>,
    Target: Clone,
{
    type Response = S::Response;
    type Error = crate::BoxError;
    type Future = ResponseFuture<S::Future, M::Error>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if self.error.is_some() {
            // A connect error is queued to be surfaced by the next `call()`;
            // stay ready without starting another connection attempt.
            return Poll::Ready(Ok(()));
        }

        loop {
            match &mut self.state {
                State::Idle => {
                    trace!("poll_ready; idle");
                    match self.mk_service.poll_ready(cx) {
                        Poll::Ready(r) => r?,
                        Poll::Pending => {
                            trace!("poll_ready; MakeService not ready");
                            return Poll::Pending;
                        }
                    }

                    let fut = self.mk_service.make_service(self.target.clone());
                    self.state = State::Connecting(fut);
                    continue;
                }
                State::Connecting(ref mut f) => {
                    trace!("poll_ready; connecting");
                    match Pin::new(f).poll(cx) {
                        Poll::Ready(Ok(service)) => {
                            self.state = State::Connected(service);
                        }
                        Poll::Pending => {
                            trace!("poll_ready; not ready");
                            return Poll::Pending;
                        }
                        Poll::Ready(Err(e)) => {
                            trace!("poll_ready; error");
                            self.state = State::Idle;
                            self.error = Some(e);
                            break;
                        }
                    }
                }
                State::Connected(ref mut inner) => {
                    trace!("poll_ready; connected");
                    match inner.poll_ready(cx) {
                        Poll::Ready(Ok(())) => {
                            trace!("poll_ready; ready");
                            return Poll::Ready(Ok(()));
                        }
                        Poll::Pending => {
                            trace!("poll_ready; not ready");
                            return Poll::Pending;
                        }
                        Poll::Ready(Err(_)) => {
                            trace!("poll_ready; error");
                            self.state = State::Idle;
                        }
                    }
                }
            }
        }

        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: Request) -> Self::Future {
        if let Some(error) = self.error.take() {
            return ResponseFuture::error(error);
        }

        let service = match self.state {
            State::Connected(ref mut service) => service,
            _ => panic!("service not ready; poll_ready must be called first"),
        };

        let fut = service.call(request);
        ResponseFuture::new(fut)
    }
}

impl<M, Target> fmt::Debug for Reconnect<M, Target>
where
    M: Service<Target> + fmt::Debug,
    M::Future: fmt::Debug,
    M::Response: fmt::Debug,
    Target: fmt::Debug,
{
    fn fmt(&self, fmt: &mut fmt::Formatter) -> fmt::Result {
        fmt.debug_struct("Reconnect")
            .field("mk_service", &self.mk_service)
            .field("state", &self.state)
            .field("target", &self.target)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    #[derive(Clone, Debug)]
    struct DummyService {
        id: usize,
    }

    impl Service<()> for DummyService {
        type Response = usize;
        type Error = &'static str;
        type Future = std::future::Ready<Result<usize, &'static str>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, _req: ()) -> Self::Future {
            std::future::ready(Ok(self.id))
        }
    }

    enum ConnectAction {
        Err(&'static str),
        Pending,
        Ok(usize),
    }

    struct ScriptedMakeService {
        actions: VecDeque<ConnectAction>,
        calls: Rc<Cell<usize>>,
    }

    impl Service<()> for ScriptedMakeService {
        type Response = DummyService;
        type Error = &'static str;
        type Future = Pin<Box<dyn Future<Output = Result<DummyService, &'static str>>>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, _target: ()) -> Self::Future {
            self.calls.set(self.calls.get() + 1);
            match self.actions.pop_front().expect("unexpected make_service") {
                ConnectAction::Err(e) => Box::pin(std::future::ready(Err(e))),
                ConnectAction::Pending => Box::pin(std::future::pending()),
                ConnectAction::Ok(id) => Box::pin(std::future::ready(Ok(DummyService { id }))),
            }
        }
    }

    #[tokio::test]
    async fn poll_ready_stays_ready_with_pending_connect_error() {
        let calls = Rc::new(Cell::new(0));
        let mk = ScriptedMakeService {
            actions: VecDeque::from([ConnectAction::Err("connect failed"), ConnectAction::Pending]),
            calls: calls.clone(),
        };
        let mut svc = tower_test::mock::Spawn::new(Reconnect::new(mk, ()));

        tokio_test::assert_ready_ok!(svc.poll_ready());
        // Repeated poll_ready before call() must remain Ready(Ok(())) and must not reconnect.
        tokio_test::assert_ready_ok!(svc.poll_ready());
        assert_eq!(calls.get(), 1);

        let err = svc.call(()).await.unwrap_err();
        assert_eq!(err.to_string(), "connect failed");
    }

    #[tokio::test]
    async fn poll_ready_does_not_connect_under_stale_error_and_reconnects_after_call() {
        let calls = Rc::new(Cell::new(0));
        let mk = ScriptedMakeService {
            actions: VecDeque::from([ConnectAction::Err("connect failed"), ConnectAction::Ok(42)]),
            calls: calls.clone(),
        };
        let mut svc = tower_test::mock::Spawn::new(Reconnect::new(mk, ()));

        tokio_test::assert_ready_ok!(svc.poll_ready());
        tokio_test::assert_ready_ok!(svc.poll_ready());
        assert_eq!(calls.get(), 1);

        // First call consumes the stored connect error.
        let err = svc.call(()).await.unwrap_err();
        assert_eq!(err.to_string(), "connect failed");

        // Subsequent poll_ready reconnects cleanly and call() reaches the new healthy service.
        tokio_test::assert_ready_ok!(svc.poll_ready());
        assert_eq!(calls.get(), 2);
        let res = svc.call(()).await.unwrap();
        assert_eq!(res, 42);
    }
}

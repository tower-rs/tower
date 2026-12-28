//! Future types

use crate::mock::error::{self, Error};
use pin_project_lite::pin_project;
use tokio::sync::oneshot;

use std::{
    future::Future,
    pin::Pin,
    task::{ready, Context, Poll},
};

pin_project! {
    /// Future of the `Mock` response.
    #[derive(Debug)]
    pub struct ResponseFuture<T, E = Error> {
        #[pin]
        rx: Option<Rx<T, E>>,
    }
}

type Rx<T, E> = oneshot::Receiver<Result<T, E>>;

impl<T, E> ResponseFuture<T, E> {
    pub(crate) fn new(rx: Rx<T, E>) -> ResponseFuture<T, E> {
        ResponseFuture { rx: Some(rx) }
    }

    pub(crate) fn closed() -> ResponseFuture<T, E> {
        ResponseFuture { rx: None }
    }
}

impl<T, E: From<error::Closed>> Future for ResponseFuture<T, E> {
    type Output = Result<T, E>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Self::Output> {
        match self.project().rx.as_pin_mut() {
            Some(rx) => match ready!(rx.poll(cx)) {
                Ok(r) => Poll::Ready(r),
                Err(_) => Poll::Ready(Err(error::Closed::new().into())),
            },
            None => Poll::Ready(Err(error::Closed::new().into())),
        }
    }
}

#![cfg(feature = "steer")]
#[path = "../support.rs"]
mod support;

use std::{
    future::{ready, Ready},
    task::{Context, Poll},
};
use tower::steer::Steer;
use tower_service::Service;

type StdError = Box<dyn std::error::Error + Send + Sync + 'static>;

struct MyService(u8, bool);

impl Service<String> for MyService {
    type Response = u8;
    type Error = StdError;
    type Future = Ready<Result<u8, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if !self.1 {
            Poll::Pending
        } else {
            Poll::Ready(Ok(()))
        }
    }

    fn call(&mut self, _req: String) -> Self::Future {
        ready(Ok(self.0))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn pick_correctly() {
    let _t = support::trace_init();
    let srvs = vec![MyService(42, true), MyService(57, true)];
    let mut st = Steer::new(srvs, |_: &_, _: &[_]| 1);

    std::future::poll_fn(|cx| st.poll_ready(cx)).await.unwrap();
    let r = st.call(String::from("foo")).await.unwrap();
    assert_eq!(r, 57);
}

#[tokio::test(flavor = "current_thread")]
async fn pending_all_ready() {
    let _t = support::trace_init();

    let srvs = vec![MyService(42, true), MyService(57, false)];
    let mut st = Steer::new(srvs, |_: &_, _: &[_]| 0);

    let p = futures_util::poll!(std::future::poll_fn(|cx| st.poll_ready(cx)));
    match p {
        Poll::Pending => (),
        _ => panic!(
            "Steer should not return poll_ready if at least one component service is not ready"
        ),
    }
}

// A service whose readiness is tracked per clone: each clone must be polled
// twice before it becomes ready, regardless of the original's state.
struct CloneSvc {
    polls: usize,
}

impl Clone for CloneSvc {
    fn clone(&self) -> Self {
        Self { polls: 0 }
    }
}

impl Service<String> for CloneSvc {
    type Response = usize;
    type Error = StdError;
    type Future = Ready<Result<usize, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.polls += 1;
        if self.polls >= 2 {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn call(&mut self, _req: String) -> Self::Future {
        ready(Ok(self.polls))
    }
}

fn pick_first(_req: &String, _services: &[CloneSvc]) -> usize {
    0
}

#[tokio::test(flavor = "current_thread")]
async fn clone_does_not_carry_readiness() {
    let _t = support::trace_init();
    let mut st = Steer::new(vec![CloneSvc { polls: 0 }], pick_first);

    // Drive the original to readiness.
    assert!(futures_util::poll!(std::future::poll_fn(|cx| st.poll_ready(cx))).is_pending());
    std::future::poll_fn(|cx| st.poll_ready(cx)).await.unwrap();

    // The clone wraps a fresh inner service that has not been polled yet, so
    // it must not report ready until its own inner service has been polled.
    let mut cloned = st.clone();
    assert!(
        futures_util::poll!(std::future::poll_fn(|cx| cloned.poll_ready(cx))).is_pending(),
        "cloned Steer must poll its cloned inner services before reporting ready"
    );
    std::future::poll_fn(|cx| cloned.poll_ready(cx))
        .await
        .unwrap();
    let r = cloned.call(String::from("foo")).await.unwrap();
    assert_eq!(r, 2);
}

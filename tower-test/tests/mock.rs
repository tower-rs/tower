use tokio_test::{assert_pending, assert_ready};
use tower_test::{assert_request_eq, mock};

#[tokio::test(flavor = "current_thread")]
async fn single_request_ready() {
    let (mut service, mut handle) = mock::spawn();

    assert_pending!(handle.poll_request());

    assert_ready!(service.poll_ready()).unwrap();

    let response = service.call("hello");

    assert_request_eq!(handle, "hello").send_response("world");

    assert_eq!(response.await.unwrap(), "world");
}

#[tokio::test(flavor = "current_thread")]
#[should_panic]
async fn backpressure() {
    let (mut service, mut handle) = mock::spawn::<_, ()>();

    handle.allow(0);

    assert_pending!(service.poll_ready());

    service.call("hello").await.unwrap();
}

#[derive(Debug, PartialEq)]
enum TestError {
    Rejected(u32),
    Closed,
}

impl From<mock::error::Closed> for TestError {
    fn from(_: mock::error::Closed) -> Self {
        Self::Closed
    }
}

#[tokio::test(flavor = "current_thread")]
async fn custom_errors() {
    let (service, mut handle) = mock::pair_with_error::<_, (), TestError>();
    let mut service = mock::Spawn::new(service);

    handle.allow(0);
    assert_pending!(service.poll_ready());
    handle.send_error(TestError::Rejected(1));
    assert!(service.is_woken());
    assert_eq!(
        assert_ready!(service.poll_ready()),
        Err(TestError::Rejected(1))
    );
    assert_pending!(service.poll_ready());

    handle.allow(1);
    assert_ready!(service.poll_ready()).unwrap();
    let response = service.call("hello");
    assert_request_eq!(handle, "hello").send_error(TestError::Rejected(2));
    assert_eq!(response.await, Err(TestError::Rejected(2)));
}

#[tokio::test(flavor = "current_thread")]
async fn custom_closed_errors() {
    let (service, mut handle) = mock::pair_with_error::<(), (), TestError>();
    let mut clone = mock::Spawn::new(service.clone());
    let mut service = mock::Spawn::new(service);

    assert_ready!(service.poll_ready()).unwrap();
    let response = service.call(());
    drop(handle.next_request().await.unwrap());
    assert_eq!(response.await, Err(TestError::Closed));

    assert_ready!(clone.poll_ready()).unwrap();
    drop(handle);
    assert_eq!(clone.call(()).await, Err(TestError::Closed));
    assert_eq!(assert_ready!(service.poll_ready()), Err(TestError::Closed));
}

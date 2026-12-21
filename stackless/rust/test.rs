mod scheduler;

use scheduler::{run, yield_now, Clock, OneShot, Wait};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Poll::Pending, Poll::Ready};

async fn reconnect(clock: &Clock, last_trade: u64) -> u64 {
    let expected = last_trade + 1;
    clock.sleep_for(3).await;
    expected
}

// The hand-written future keeps the timer and expected across polls.
enum Reconnect<'a> {
    Start(&'a Clock, u64),
    Waiting(Wait, u64),
    Done,
}

impl Future for Reconnect<'_> {
    type Output = u64;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u64> {
        if let Self::Start(clock, last_trade) = *self {
            let expected = last_trade + 1;
            *self = Self::Waiting(clock.sleep_for(3), expected);
        }

        let Self::Waiting(sleep, expected) = &mut *self else {
            panic!("polled after completion");
        };
        // Pass the task's waker down to the timer.
        if Pin::new(sleep).poll(cx).is_pending() {
            return Pending;
        }
        let result = *expected;
        *self = Self::Done;
        Ready(result)
    }
}

async fn feed(clock: &Clock, space: Wait, manual: bool) {
    yield_now().await;

    // Both versions run inside the feed task and share its waker.
    let expected = if manual {
        Reconnect::Start(clock, 41).await
    } else {
        reconnect(clock, 41).await
    };
    assert_eq!(clock.now.get(), 3);

    space.await;
    assert_eq!(clock.now.get(), 5);
    assert_eq!(expected, 42);
}

async fn writer(clock: &Clock, space: &OneShot) {
    clock.sleep_for(5).await;
    space.wake();
}

fn main() {
    let manual = std::env::args().any(|arg| arg == "--manual");
    let clock = Clock::default();
    let space = Rc::new(OneShot::default());
    let feed = feed(&clock, Wait(space.clone()), manual);
    let writer = writer(&clock, &space);
    run(&clock, vec![Box::pin(feed), Box::pin(writer)]);
}

#[test]
fn early_and_late_wakes() {
    use std::cell::Cell;

    for early in [true, false] {
        let clock = Clock::default();
        let event = Rc::new(OneShot::default());
        let done = Cell::new(false);
        if early {
            event.wake();
        }

        let wait = async {
            clock.sleep_for(0).await;
            Wait(event.clone()).await;
            done.set(true);
        };
        let signal = async {
            event.wake();
            event.wake();
            // A late wake queues the waiter for a later poll.
            assert_eq!(done.get(), early);
        };
        run(&clock, vec![Box::pin(wait), Box::pin(signal)]);
        assert!(done.get() && clock.now.get() == 0);
    }
}

#[test]
fn both_reconnects_keep_the_local() {
    let clock = Clock::default();
    let a = async { assert_eq!(reconnect(&clock, 88).await, 89) };
    let b = async { assert_eq!(Reconnect::Start(&clock, 88).await, 89) };
    run(&clock, vec![Box::pin(a), Box::pin(b)]);
    assert_eq!(clock.now.get(), 3);
}

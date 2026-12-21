use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::task::{Context, Poll, Poll::Pending, Poll::Ready, Wake, Waker};

// Both the writer and the clock can signal a single waiter.
#[derive(Default)]
pub struct OneShot {
    fired: Cell<bool>,
    waiter: Cell<Option<Waker>>,
}

impl OneShot {
    pub fn wake(&self) {
        self.fired.set(true);
        if let Some(waker) = self.waiter.take() {
            waker.wake();
        }
    }
}

pub struct Wait(pub Rc<OneShot>);

impl Future for Wait {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0.fired.get() {
            return Ready(());
        }
        // Save the current task's waker before returning control to the executor.
        self.0.waiter.set(Some(cx.waker().clone()));
        Pending
    }
}

pub async fn yield_now() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            return Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref(); // Request another turn before yielding.
        Pending
    })
    .await
}

#[derive(Default)]
pub struct Clock {
    pub now: Cell<u64>,
    timers: RefCell<BTreeMap<u64, Vec<Rc<OneShot>>>>,
}

impl Clock {
    pub fn sleep_for(&self, ticks: u64) -> Wait {
        let timer = Rc::new(OneShot::default());
        if ticks == 0 {
            timer.wake();
        } else {
            let at = self.now.get() + ticks;
            self.timers
                .borrow_mut()
                .entry(at)
                .or_default()
                .push(timer.clone());
        }
        Wait(timer)
    }
}

// A waker queues the root task ID, even when a nested wait saved it.
struct Schedule {
    id: usize,
    tx: mpsc::Sender<usize>,
}

impl Wake for Schedule {
    fn wake(self: Arc<Self>) {
        let _ = self.tx.send(self.id);
    }
}

// Moving a task in the vector leaves the pinned future at a stable address.
pub type Task<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

pub fn run(clock: &Clock, tasks: Vec<Task<'_>>) {
    // One thread polls the tasks. The channel carries ready task IDs.
    let (tx, ready) = mpsc::channel();
    let mut tasks: Vec<_> = tasks.into_iter().map(Some).collect();
    for id in 0..tasks.len() {
        tx.send(id).unwrap();
    }

    loop {
        while let Ok(id) = ready.try_recv() {
            let Some(task) = &mut tasks[id] else {
                continue;
            };
            let waker = Waker::from(Arc::new(Schedule { id, tx: tx.clone() }));
            let mut cx = Context::from_waker(&waker);
            if task.as_mut().poll(&mut cx).is_ready() {
                tasks[id] = None; // Drop the future while keeping other IDs stable.
            }
        }

        // Advance simulated time when the ready queue is empty.
        let Some((at, timers)) = clock.timers.borrow_mut().pop_first() else {
            break;
        };
        clock.now.set(at);
        for timer in timers {
            timer.wake();
        }
    }
    assert!(tasks.iter().all(Option::is_none), "parked with no wakeup");
}

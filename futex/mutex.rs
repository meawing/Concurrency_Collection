// A mutex on a futex: the Rust counterpart of mutex.h in this folder. No crates.
// Linux only, like mutex.h.
//
// Build and run: rustc --edition 2021 -O mutex.rs && ./mutex
//
// Same three states as mutex.h. Locking and unlocking without contention is one atomic
// instruction in user space; the kernel is entered only to sleep or to wake a sleeper.
// The slow path is the shorter variant: it writes 2 with one swap, where mutex.h uses
// two compare-exchanges.

use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;

// The two kernel calls, as in mutex.h:
//   futex_wait(state, expected)  atomically: if *state == expected, sleep on its address
//   futex_wake_one(state)        wake one thread sleeping on that address
// Real code takes them from a crate: libc (libc::SYS_futex) or atomic-wait.

#[cfg(target_os = "linux")]
mod sys {
    use std::ffi::{c_int, c_long, c_void};
    use std::ptr::null;
    use std::sync::atomic::AtomicU32;

    extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }

    // The number of the futex call differs by processor.
    #[cfg(target_arch = "x86_64")]
    const SYS_FUTEX: c_long = 202;
    #[cfg(target_arch = "aarch64")]
    const SYS_FUTEX: c_long = 98;

    const FUTEX_WAIT: c_int = 0;
    const FUTEX_WAKE: c_int = 1;

    pub fn futex_wait(state: &AtomicU32, expected: u32) {
        let (no_timeout, unused) = (null::<c_void>(), null::<c_void>());
        unsafe { syscall(SYS_FUTEX, state.as_ptr(), FUTEX_WAIT, expected, no_timeout, unused, 0) };
    }

    pub fn futex_wake_one(state: &AtomicU32) {
        let (no_timeout, unused) = (null::<c_void>(), null::<c_void>());
        unsafe { syscall(SYS_FUTEX, state.as_ptr(), FUTEX_WAKE, 1, no_timeout, unused, 0) };
    }
}

const UNLOCKED: u32 = 0;
const LOCKED: u32 = 1; // locked, no waiters
const CONTENDED: u32 = 2; // locked, there may be waiters

pub struct Mutex<T> {
    state: AtomicU32,
    value: UnsafeCell<T>, // the protected data lives inside the mutex
}

// Sharing the mutex between threads is safe: lock() lets one thread at a time reach `value`.
unsafe impl<T: Send> Sync for Mutex<T> {}

// Holding a Guard means holding the lock. Dropping it unlocks.
pub struct Guard<'a, T> {
    mutex: &'a Mutex<T>,
}

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Self { state: AtomicU32::new(UNLOCKED), value: UnsafeCell::new(value) }
    }

    pub fn lock(&self) -> Guard<'_, T> {
        // Fast path: nobody holds it. One atomic instruction, no system call.
        let free = self
            .state
            .compare_exchange(UNLOCKED, LOCKED, Ordering::Acquire, Ordering::Relaxed)
            .is_ok();
        if !free {
            // Slow path: write CONTENDED and look at what was there before.
            //   UNLOCKED: it was released meanwhile, and now it is ours. It stays marked
            //             CONTENDED, because other threads may still be asleep.
            //   otherwise: it is held. Sleep, unless the state has changed since the swap,
            //             then try again. Waking for no reason is harmless: the loop re-checks.
            while self.state.swap(CONTENDED, Ordering::Acquire) != UNLOCKED {
                sys::futex_wait(&self.state, CONTENDED);
            }
        }
        Guard { mutex: self }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        // Unlock. A system call is needed only if someone may be asleep.
        if self.mutex.state.swap(UNLOCKED, Ordering::Release) == CONTENDED {
            sys::futex_wake_one(&self.mutex.state);
        }
    }
}

impl<T> Deref for Guard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        unsafe { &*self.mutex.value.get() }
    }
}

impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.mutex.value.get() }
    }
}

fn main() {
    let counter = Mutex::new(0u64);
    thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..200_000 {
                    *counter.lock() += 1; // the guard unlocks at the end of the statement
                }
            });
        }
    });
    println!("{}", *counter.lock()); // 1600000
}

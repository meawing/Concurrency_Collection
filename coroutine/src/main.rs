// A stackful coroutine: the Rust counterpart of ../coroutine.hpp and ../coroutine.cpp,
// together with the two pieces of ../../lines/ctx it stands on: the stack and the switch.
// No crates. x86-64 only, like lines/ctx/ctx.S.
//
// Build and run: rustc --edition 2021 main.rs && ./main
// On an Apple-silicon Mac, once: rustup target add x86_64-apple-darwin
// and then build with: --target x86_64-apple-darwin   (the program runs under Rosetta)

use std::cell::{Cell, RefCell};
use std::ptr;
use std::rc::Rc;

#[cfg(not(target_arch = "x86_64"))]
compile_error!("x86-64 only: the switch below is x86-64 assembly, as in lines/ctx/ctx.S");

// SwitchContext from ctx.S, instruction for instruction.
//
// Push the six registers a function must preserve, store the stack pointer in *from,
// load it from *to, pop the six registers saved on that stack, and return into whatever
// that stack was doing. `naked` means: the function is exactly these instructions.
#[unsafe(naked)]
unsafe extern "C" fn switch_context(from: *mut *mut u8, to: *const *mut u8) {
    core::arch::naked_asm!(
        "pushq %r15",
        "pushq %r14",
        "pushq %r13",
        "pushq %r12",
        "pushq %rbx",
        "pushq %rbp",
        "movq %rsp, (%rdi)", // *from = rsp
        "movq (%rsi), %rsp", // rsp = *to
        "popq %rbp",
        "popq %rbx",
        "popq %r12",
        "popq %r13",
        "popq %r14",
        "popq %r15",
        "retq",
        options(att_syntax),
    )
}

// The first function to run on a new stack. Its real argument is the 7th: the first six
// travel in registers, which hold nothing useful at that moment; the 7th is read from
// the stack, where setup_stack puts it. (StaticTrampoline in ctx.cpp.)
type Entry = extern "C" fn(usize, usize, usize, usize, usize, usize, *mut State) -> !;

// SetupContext from ctx.S, in plain Rust: write onto the empty stack what switch_context
// expects to find there, so that the first switch "returns" into `entry`.
unsafe fn setup_stack(stack: &mut [u8], entry: Entry, arg: *mut State) -> *mut u8 {
    let top = stack.as_mut_ptr().add(stack.len()) as usize;
    let entry_rsp = ((top - 64) & !15) + 8; // the stack pointer when `entry` starts
    let frame = (entry_rsp - 56) as *mut usize;
    for i in 0..6 {
        frame.add(i).write(0); // rbp, rbx, r12, r13, r14, r15
    }
    frame.add(6).write(entry as usize); // the "return address" for the first switch
    frame.add(8).write(arg as usize); // the 7th argument of `entry`
    frame as *mut u8
}

const STACK_SIZE: usize = 8 << 20; // 8 MiB, as in lines/ctx/stack.cpp

struct State {
    routine: Option<Box<dyn FnOnce()>>,
    completed: bool,
    stack: Vec<u8>,      // heap memory; no guard pages, unlike lines::Stack
    rsp: *mut u8,        // where the coroutine is       (ctx_ in the C++)
    caller_rsp: *mut u8, // where whoever resumed it is  (caller_ctx_)
}

pub struct Coroutine {
    // In a Box: the new stack holds the address of the State, and a Box keeps that
    // address fixed when the Coroutine itself is moved.
    state: Box<State>,
}

thread_local! {
    // The coroutine running on this thread, for suspend(). (`current` in the C++.)
    static CURRENT: Cell<*mut State> = const { Cell::new(ptr::null_mut()) };
}

impl Coroutine {
    // Prepares the stack. Runs nothing.
    pub fn new(routine: impl FnOnce() + 'static) -> Self {
        let mut state = Box::new(State {
            routine: Some(Box::new(routine)),
            completed: false,
            stack: vec![0; STACK_SIZE],
            rsp: ptr::null_mut(),
            caller_rsp: ptr::null_mut(),
        });
        let arg: *mut State = &mut *state;
        state.rsp = unsafe { setup_stack(&mut state.stack, run, arg) };
        Coroutine { state }
    }

    // Runs the coroutine from where it stopped, until it suspends or finishes.
    pub fn resume(&mut self) {
        let state: *mut State = &mut *self.state;
        unsafe {
            if (*state).completed {
                return;
            }
            let previous = CURRENT.replace(state);
            // Save our place in caller_rsp, continue from rsp. The call comes back when
            // the coroutine suspends or finishes.
            switch_context(&raw mut (*state).caller_rsp, &raw const (*state).rsp);
            CURRENT.set(previous);
        }
    }

    // Called from inside a coroutine, at any depth: go back to whoever resumed it.
    pub fn suspend() {
        let state = CURRENT.get();
        assert!(!state.is_null(), "suspend() called outside a coroutine");
        // Save our place in rsp, continue from caller_rsp.
        unsafe { switch_context(&raw mut (*state).rsp, &raw const (*state).caller_rsp) };
    }

    pub fn is_completed(&self) -> bool {
        self.state.completed
    }
}

// Coroutine::Run in the C++: entered once, by the first resume().
extern "C" fn run(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize, state: *mut State) -> ! {
    unsafe {
        let routine = (*state).routine.take().expect("a coroutine starts once");
        routine();
        (*state).completed = true;
        // There is nothing below this function to return to: leave for the last time.
        switch_context(&raw mut (*state).rsp, &raw const (*state).caller_rsp);
    }
    unreachable!()
}

// The two tests of ../test.cpp.
fn main() {
    // "Stackful": suspend from three calls deep.
    fn h(steps: &RefCell<Vec<i32>>) {
        steps.borrow_mut().push(1);
        Coroutine::suspend();
        steps.borrow_mut().push(2);
    }
    fn g(steps: &RefCell<Vec<i32>>) {
        h(steps);
    }
    fn f(steps: &RefCell<Vec<i32>>) {
        g(steps);
    }

    let steps = Rc::new(RefCell::new(Vec::new()));
    let shared = Rc::clone(&steps);
    let mut coro = Coroutine::new(move || f(&shared));

    steps.borrow_mut().push(3);
    coro.resume();
    steps.borrow_mut().push(4);
    coro.resume();
    steps.borrow_mut().push(5);

    assert!(coro.is_completed());
    assert_eq!(*steps.borrow(), [3, 1, 4, 2, 5]);
    println!("stackful: {:?}", steps.borrow());

    // "Folded coroutine": a coroutine inside a coroutine.
    let steps = Rc::new(RefCell::new(Vec::new()));
    let outer = Rc::clone(&steps);
    let mut coro = Coroutine::new(move || {
        let inner = Rc::clone(&outer);
        let mut folded = Coroutine::new(move || {
            inner.borrow_mut().push(1);
            Coroutine::suspend();
            inner.borrow_mut().push(2);
        });

        outer.borrow_mut().push(3);
        folded.resume();
        outer.borrow_mut().push(4);
        Coroutine::suspend();
        outer.borrow_mut().push(5);
        folded.resume();

        assert!(folded.is_completed());
        outer.borrow_mut().push(6);
    });

    steps.borrow_mut().push(7);
    coro.resume();
    steps.borrow_mut().push(8);
    coro.resume();

    assert!(coro.is_completed());
    assert_eq!(*steps.borrow(), [7, 3, 1, 4, 8, 5, 2, 6]);
    println!("folded:   {:?}", steps.borrow());
}

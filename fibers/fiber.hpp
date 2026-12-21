#pragma once

#include <libassert/assert.hpp>
#include <chrono>
#include <functional>
#include <memory>
#include <atomic>

#include "coro/coroutine.hpp"
#include "tp/tp.hpp"
#include <lines/util/thread_local.hpp>

class Fiber;

// Whoever holds a handle keeps the fiber alive.
using FiberHandle = std::shared_ptr<Fiber>;

// Receives a fiber that has just parked. Runs on the worker thread, after the fiber has
// left its stack. It keeps the handle somewhere and calls Wake() on it later.
using ParkCallback = std::function<void(FiberHandle)>;

class Fiber : public std::enable_shared_from_this<Fiber> {
public:
    enum class State { Runnable, Running, Suspended, Parked, Dead };

    template <class F>
    explicit Fiber(F&& f, ThreadPool* tp = nullptr)
        : routine_(std::forward<F>(f)), tp_(tp), state_(State::Runnable) {
        coro_ = new Coroutine([this]() {
            try {
                routine_();
            } catch (...) {
                // Handle exceptions
            }
            state_ = State::Dead;
        });
    }

    ~Fiber() {
        delete coro_;
    }

    void Resume();
    void Suspend();

    // Like Suspend(), but the fiber does not go back into the pool's queue: it waits,
    // using no thread, until someone calls Wake(). Needs a pool.
    void Park(ParkCallback on_parked);

    // Puts a parked fiber back into the pool's queue. Can be called from any thread.
    // Call it once per Park(); a repeated call is ignored.
    void Wake();

    State GetState() const {
        return state_;
    }

    static Fiber* This();

private:
    void Schedule();

private:
    Routine routine_;
    Coroutine* coro_;
    ThreadPool* tp_;
    std::atomic<State> state_;
    ParkCallback on_parked_;  // set by Park(), taken by Resume()

    static thread_local Fiber* current_fiber;
};

namespace api {

template <class F>
void Spawn(F&& f, ThreadPool* tp) {
    // Use shared_ptr to manage the fiber's lifetime
    auto fiber = std::make_shared<Fiber>(std::forward<F>(f), tp);

    // Capture the shared_ptr in the lambda to keep the fiber alive
    if (tp) {
        tp->Submit([fiber]() { fiber->Resume(); });
    } else {
        fiber->Resume();
    }
}

template <class F>
void Spawn(F&& f) {
    Spawn(std::forward<F>(f), ThreadPool::This());
}

void Yield();

// Parks the current fiber: see Fiber::Park().
void Park(ParkCallback on_parked);

// The current fiber waits for `duration` without occupying a worker thread.
// One timer thread wakes all sleeping fibers. It is a real thread, so this works only
// in the real-thread build (LINES_THREADS).
void SleepFor(std::chrono::milliseconds duration);

}  // namespace api

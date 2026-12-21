#pragma once

#include "task.hpp"

#include <deque>
#include <map>
#include <vector>

// A single thread runs one ready coroutine at a time.
struct Scheduler {
    Scheduler() = default;
    Scheduler(const Scheduler&) = delete;

    using Tick = unsigned long long;
    Tick now = 0;

    // Roots own their frames. The queues borrow handles to roots or children.
    std::vector<Task<>> roots;
    std::deque<Handle> ready;
    std::multimap<Tick, Handle> timers;

    void Spawn(Task<> task);
    bool RunOne();
    void Run();

    struct YieldAwaiter {
        Scheduler& loop;

        bool await_ready() const { return false; }

        void await_suspend(Handle h) const {
            loop.ready.push_back(h);  // Give the other ready tasks a turn.
        }

        void await_resume() const {}
    };

    struct Sleep {
        Scheduler& loop;
        Tick deadline;

        // An expired deadline lets the caller continue without suspending.
        bool await_ready() const { return deadline <= loop.now; }

        void await_suspend(Handle h) const {
            loop.timers.emplace(deadline, h);
        }

        void await_resume() const {}
    };

    YieldAwaiter Yield() { return {*this}; }
    Sleep SleepFor(Tick ticks) { return {*this, now + ticks}; }
};

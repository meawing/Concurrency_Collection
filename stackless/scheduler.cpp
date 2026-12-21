#include "scheduler.hpp"

#include <stdexcept>
#include <utility>

void Scheduler::Spawn(Task<> task) {
    if (!task.frame) {
        throw std::logic_error("empty task");
    }
    roots.push_back(std::move(task));
    ready.push_back(roots.back().frame);
}

bool Scheduler::RunOne() {
    // Advance simulated time only when no coroutine is ready.
    if (ready.empty() && !timers.empty()) {
        now = timers.begin()->first;
        while (!timers.empty() && timers.begin()->first == now) {
            ready.push_back(timers.begin()->second);
            timers.erase(timers.begin());
        }
    }
    if (ready.empty()) {
        return false;
    }

    auto next = ready.front();
    ready.pop_front();
    // The parent may destroy a completed child before resume() returns.
    next.resume();
    return true;
}

void Scheduler::Run() {
    while (RunOne()) {
    }

    // An empty queue can also mean a waiter has no one left to wake it.
    for (auto& root : roots) {
        if (!root.frame.done()) {
            throw std::logic_error("parked with no wakeup");
        }
    }

    // A root has no parent to collect its exception.
    for (auto& root : std::exchange(roots, {})) {
        root.await_resume();
    }
}

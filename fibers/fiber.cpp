#include "fiber.hpp"

#include <lines/util/thread_local.hpp>

#include <condition_variable>
#include <mutex>
#include <queue>
#include <thread>
#include <vector>

thread_local Fiber* Fiber::current_fiber = nullptr;

void Fiber::Resume() {
    if (state_ == State::Dead) {
        return;
    }

    Fiber* prev = current_fiber;
    current_fiber = this;

    state_ = State::Running;
    coro_->Resume();

    // After resuming, check the state
    if (state_ == State::Dead) {
        // The fiber has completed its execution
    } else if (state_ == State::Suspended) {
        // The fiber has yielded, reschedule it
        if (tp_) {
            Schedule();
        }
    } else if (state_ == State::Parked) {
        // The fiber has parked: it goes into no queue, it is handed to whoever will wake it.
        // This is done here, after the switch back, and not by the fiber itself: a Wake()
        // from another thread must not resume the fiber while it is still on its stack.
        ParkCallback on_parked = std::move(on_parked_);
        on_parked_ = nullptr;
        tp_->Hold();  // until Wake(): ThreadPool::Wait() must not return while a fiber is parked
        on_parked(shared_from_this());
        // From here on the fiber may already be running on another worker: do not touch it.
    }

    current_fiber = prev;
}

void Fiber::Suspend() {
    ASSERT(current_fiber == this);
    state_ = State::Suspended;
    coro_->Suspend();
    // When we return here, we've been resumed
    state_ = State::Running;
}

void Fiber::Park(ParkCallback on_parked) {
    ASSERT(current_fiber == this);
    ASSERT(tp_ != nullptr);
    on_parked_ = std::move(on_parked);
    state_ = State::Parked;
    coro_->Suspend();
    // When we return here, someone has called Wake() and a worker has resumed us
    state_ = State::Running;
}

void Fiber::Wake() {
    // Only a parked fiber can be woken, and only once: Parked -> Runnable succeeds for
    // one caller.
    State expected = State::Parked;
    if (state_.compare_exchange_strong(expected, State::Runnable)) {
        Schedule();
        tp_->Release();  // the queued task now keeps ThreadPool::Wait() waiting instead
    }
}

void Fiber::Schedule() {
    if (tp_) {
        // Create a shared_ptr from this to keep the fiber alive during scheduling
        auto self = shared_from_this();
        tp_->Submit([self]() { self->Resume(); });
    }
}

Fiber* Fiber::This() {
    return current_fiber;
}

namespace {

using Clock = std::chrono::steady_clock;

// One thread that wakes sleeping fibers at their deadlines. It sleeps in the kernel until
// the earliest deadline comes, or until a new sleeper is added.
class Timer {
public:
    Timer() : thread_([this]() { Run(); }) {
    }

    ~Timer() {
        {
            std::lock_guard guard(mutex_);
            stopping_ = true;
        }
        changed_.notify_one();
        thread_.join();
    }

    void WakeAt(Clock::time_point deadline, FiberHandle fiber) {
        {
            std::lock_guard guard(mutex_);
            sleepers_.push({deadline, std::move(fiber)});
        }
        changed_.notify_one();
    }

private:
    struct Sleeper {
        Clock::time_point deadline;
        FiberHandle fiber;

        bool operator>(const Sleeper& other) const {
            return deadline > other.deadline;
        }
    };

    void Run() {
        std::unique_lock lock(mutex_);
        while (!stopping_) {
            if (sleepers_.empty()) {
                changed_.wait(lock);
                continue;
            }

            Clock::time_point deadline = sleepers_.top().deadline;
            if (Clock::now() < deadline) {
                // Waking early is harmless: the loop looks at the queue again.
                changed_.wait_until(lock, deadline);
                continue;
            }

            FiberHandle fiber = sleepers_.top().fiber;
            sleepers_.pop();
            lock.unlock();
            fiber->Wake();
            lock.lock();
        }
    }

private:
    std::mutex mutex_;
    std::condition_variable changed_;
    // The earliest deadline is on top.
    std::priority_queue<Sleeper, std::vector<Sleeper>, std::greater<>> sleepers_;
    bool stopping_ = false;
    std::thread thread_;  // declared last: it starts when the members above are ready
};

}  // namespace

namespace api {

void Yield() {
    Fiber* current = Fiber::This();
    if (current) {
        current->Suspend();
    }
}

void Park(ParkCallback on_parked) {
    Fiber* current = Fiber::This();
    ASSERT(current != nullptr);
    current->Park(std::move(on_parked));
}

void SleepFor(std::chrono::milliseconds duration) {
    static Timer timer;  // started by the first sleep, stopped at program exit

    Clock::time_point deadline = Clock::now() + duration;
    Park([deadline](FiberHandle fiber) { timer.WakeAt(deadline, std::move(fiber)); });
}

}  // namespace api

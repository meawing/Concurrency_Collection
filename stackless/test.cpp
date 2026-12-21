#include "scheduler.hpp"

#include <cassert>
#include <stdexcept>
#include <string>
#include <string_view>

// Save the resume point and the local that must survive the wait.
struct ReconnectFrame {
    int last_trade;
    enum { Start, AfterSleep, Done } next = Start;
    int expected = 0;

    void Resume(bool timer_ready) {
        assert(next != Done);
        if (next == Start) {
            expected = last_trade + 1;
            next = AfterSleep;
        }
        if (!timer_ready) {
            return;  // The caller can resume this frame later.
        }
        next = Done;
    }
};

void Manual() {
    ReconnectFrame frame{41};
    frame.Resume(false);
    assert(frame.next == ReconnectFrame::AfterSleep && frame.expected == 42);
    frame.Resume(true);
    assert(frame.next == ReconnectFrame::Done && frame.expected == 42);

    ReconnectFrame fast{41};
    fast.Resume(true);
    assert(fast.next == ReconnectFrame::Done && fast.expected == 42);
}

// The compiler now saves the resume point and expected in the coroutine frame.
Task<int> Reconnect(Scheduler& loop, int last_trade) {
    int expected = last_trade + 1;
    co_await loop.SleepFor(3);
    co_return expected;
}

void YieldUnit() {
    Scheduler loop;
    std::string trace;
    auto work = [&](char name) -> Task<> {
        trace += name;
        co_await loop.Yield();
        trace += name;
    };

    loop.Spawn(work('A'));
    loop.Spawn(work('B'));
    assert(trace.empty());  // Spawn only queues the first resume.

    loop.RunOne();
    assert(trace == "A" && loop.ready.size() == 2);  // B, then A.
    loop.Run();
    assert(trace == "ABAB");
}

void SleepUnit() {
    Scheduler loop;
    std::string trace;
    auto work = [&](char name, int delay) -> Task<> {
        co_await loop.SleepFor(delay);
        trace += name;
    };

    loop.Spawn(work('A', 5));
    loop.Spawn(work('B', 0));
    loop.Spawn(work('C', 3));
    loop.Spawn(work('D', 3));

    loop.RunOne();  // A waits until tick 5.
    loop.RunOne();  // B finishes immediately.
    assert(trace == "B" && loop.now == 0);
    loop.Run();
    assert(trace == "BCDA" && loop.now == 5);  // C and D share a deadline.
}

// A single waiter. A signal sent before the wait is remembered.
struct OneShot {
    Scheduler& loop;
    bool fired = false;
    Handle waiter{};

    explicit OneShot(Scheduler& loop) : loop(loop) {}
    OneShot(const OneShot&) = delete;

    bool await_ready() const { return fired; }

    void await_suspend(Handle h) {
        if (waiter) {
            throw std::logic_error("second waiter");
        }
        waiter = h;
    }

    void await_resume() const {}

    bool Wake() {
        if (fired) {
            return false;
        }
        fired = true;
        if (waiter) {
            loop.ready.push_back(waiter);
            waiter = {};
        }
        return true;
    }
};

Task<> Feed(Scheduler& loop, OneShot& space) {
    co_await loop.Yield();

    // The timer queues Reconnect. Its final_suspend resumes Feed directly.
    int expected = co_await Reconnect(loop, 41);
    assert(loop.now == 3);

    co_await space;
    assert(loop.now == 5);
    assert(expected == 42);
}

Task<> Writer(Scheduler& loop, OneShot& space) {
    co_await loop.SleepFor(5);
    space.Wake();  // Queue Feed for a later turn.
}

void FeedAndWriter() {
    Scheduler loop;
    OneShot space(loop);
    loop.Spawn(Feed(loop, space));
    loop.Spawn(Writer(loop, space));
    loop.Run();
}

void ParkAndWake() {
    for (bool early : {true, false}) {
        Scheduler loop;
        OneShot space(loop);
        bool ran = false;
        auto consume = [&]() -> Task<> {
            co_await space;
            ran = true;
        };

        loop.Spawn(consume());
        if (early) {
            space.Wake();
        }
        loop.RunOne();
        assert(ran == early && loop.ready.empty());

        space.Wake();
        space.Wake();
        assert(loop.ready.size() == (early ? 0 : 1));
        loop.Run();
        assert(ran);
    }
}

void NestedFrames() {
    // Count one live local in each frame, including while both calls are suspended.
    struct Local {
        int& count;
        explicit Local(int& count) : count(count) { ++count; }
        ~Local() { --count; }
    };

    enum Exit { Stop, Finish, Fail };
    for (Exit exit : {Stop, Finish, Fail}) {
        int alive = 0;
        int result = 0;
        try {
            Scheduler loop;
            auto child = [&]() -> Task<int> {
                Local guard(alive);
                co_await loop.SleepFor(3);
                if (exit == Fail) {
                    throw std::runtime_error("child failed");
                }
                co_return 42;
            };
            auto parent = [&]() -> Task<> {
                Local guard(alive);
                result = co_await child();
            };

            loop.Spawn(parent());
            loop.RunOne();
            assert(alive == 2 && result == 0 && loop.timers.size() == 1);

            // Stopping here destroys the parent and its suspended child.
            if (exit != Stop) {
                loop.RunOne();  // The child returns directly to the parent.
                assert(alive == 0 && loop.now == 3);
                loop.Run();
                assert(exit == Finish);
            }
        } catch (const std::runtime_error& error) {
            assert(exit == Fail && std::string_view(error.what()) == "child failed");
        }
        assert(alive == 0 && result == (exit == Finish ? 42 : 0));
    }
}

int main(int argc, char** argv) {
    std::string_view mode = argc > 1 ? argv[1] : "";
    if (mode == "--manual") {
        Manual();
    } else if (mode == "--test") {
        YieldUnit();
        SleepUnit();
        ParkAndWake();
        NestedFrames();
    } else {
        FeedAndWriter();
    }
}

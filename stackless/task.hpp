#pragma once

#include <coroutine>
#include <exception>
#include <stdexcept>
#include <utility>

// A handle refers to a frame. Its owning Task decides when to destroy it.
using Handle = std::coroutine_handle<>;

// The compiler calls return_value for co_return x and return_void for co_return.
template <class T>
struct Result {
    T value{};

    void return_value(T v) { value = std::move(v); }
    T Take() { return std::move(value); }
};

template <>
struct Result<void> {
    void return_void() {}
    void Take() {}
};

template <class T = void>
struct [[nodiscard]] Task {
    struct promise_type;
    using TypedHandle = std::coroutine_handle<promise_type>;

    // The compiler creates one promise inside each coroutine frame.
    struct promise_type : Result<T> {
        Handle parent = std::noop_coroutine();
        std::exception_ptr error;

        Task get_return_object() {
            return Task(TypedHandle::from_promise(*this));
        }

        // Calling a coroutine creates its Task. The first resume starts the body.
        std::suspend_always initial_suspend() noexcept {
            return {};
        }

        void unhandled_exception() {
            error = std::current_exception();
        }

        struct Finish : std::suspend_always {
            Handle await_suspend(TypedHandle child) const noexcept {
                // Resume the parent directly. A root has the no-op handle.
                return child.promise().parent;
            }
        };

        // Keep the frame alive until the caller has read the result.
        Finish final_suspend() noexcept {
            return {};
        }
    };

    TypedHandle frame;

    explicit Task(TypedHandle h) : frame(h) {}
    Task(Task&& other) noexcept : frame(std::exchange(other.frame, {})) {}

    ~Task() {
        if (frame) {
            frame.destroy();
        }
    }

    // The parent keeps the child Task in its frame across co_await.
    Task operator co_await() && {
        if (!frame) {
            throw std::logic_error("empty child task");
        }
        return std::move(*this);
    }

    bool await_ready() const { return false; }

    Handle await_suspend(Handle parent) {
        frame.promise().parent = parent;
        return frame;  // Transfer control to the child in the same scheduler turn.
    }

    T await_resume() {
        auto& promise = frame.promise();
        if (promise.error) {
            std::rethrow_exception(promise.error);
        }
        return promise.Take();
    }
};

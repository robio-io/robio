// SPDX-License-Identifier: MPL-2.0
//! Shared deadlines for live rooms and the paced loopback harness.
use std::time::Instant;

pub fn wait_until(deadline: Instant) {
    #[cfg(target_os = "macos")]
    if precise::wait(deadline) {
        return;
    }
    if let Some(delay) = deadline.checked_duration_since(Instant::now()) {
        std::thread::sleep(delay);
    }
}

#[cfg(target_os = "macos")]
mod precise {
    use nix::libc;
    use std::{
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        time::Instant,
    };

    // Sleep coalescing can consume a large fraction of a 7.8 ms frame.
    // Use one private queue per tick thread, never spin or raise process priority.
    thread_local! {
        static TIMER:Option<OwnedFd>={
            // SAFETY: a successful kqueue returns a new descriptor owned by this thread.
            let fd=unsafe{libc::kqueue()};
            (fd>=0).then(||unsafe{OwnedFd::from_raw_fd(fd)})
        };
    }
    pub(super) fn wait(deadline: Instant) -> bool {
        TIMER.with(|queue| {
            let Some(queue) = queue else { return false };
            let Some(delay) = deadline.checked_duration_since(Instant::now()) else {
                return true;
            };
            if delay.is_zero() {
                return true;
            }
            let timer = libc::kevent {
                ident: 1,
                filter: libc::EVFILT_TIMER,
                flags: libc::EV_ADD | libc::EV_ONESHOT,
                fflags: libc::NOTE_NSECONDS | libc::NOTE_CRITICAL,
                data: delay.as_nanos().min(isize::MAX as u128) as isize,
                udata: std::ptr::null_mut(),
            };
            let mut event = timer;
            // SAFETY: one initialized change and one writable result. Only
            // this thread uses the queue. Fall back on interruption or error.
            let n = unsafe {
                libc::kevent(
                    queue.as_raw_fd(),
                    &timer,
                    1,
                    &mut event,
                    1,
                    std::ptr::null(),
                )
            };
            n == 1 && event.flags & libc::EV_ERROR == 0 && Instant::now() >= deadline
        })
    }
}

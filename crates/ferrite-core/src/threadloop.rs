//! SAFE-8.6 (ferrite#477): the thread-mode main loop and the store's flash wait. The store's writes are plain
//! functions run by the main loop between two polls of the thread executor (UI, Link, GPS); while the chip is busy
//! the store's 1 ms wait ([`pause`]) polls those tasks from inside, so they run exactly where they ran while the
//! old Storage task awaited its timer, and nowhere else. The Radio, DSP and input tasks are interrupt executors: they
//! preempt all of this, as before.
//!
//! The one thing that must never happen is a poll from inside a poll: a task that called a store function that
//! waits would have its own future polled again. The firmware's build check (stackcheck's call graph) keeps the
//! wait reachable only from the store's job; [`pause`] is the runtime belt: called inside a poll it busy-waits
//! the 1 ms instead, and counts it.

/// The main loop's parts, the firmware's (and the tests').
pub trait Thread {
    /// Polls the thread executor's ready tasks once (and what follows every poll: watchdog, stack floor).
    fn poll(&mut self);
    /// Sleeps until the next event (at once if a task was woken since the poll).
    fn sleep(&mut self);
    /// A poll is running now (the store's wait was called from inside a task).
    fn in_poll(&self) -> bool;
    /// Starts the wait's 1 ms timer.
    fn arm(&mut self);
    /// The timer [`Thread::arm`] started has fired.
    fn ticked(&self) -> bool;
    /// Busy-waits 1 ms, polling nothing, and counts it (the runtime belt).
    fn spin(&mut self);
}

/// One turn of the main loop: the tasks polled, then one piece of the store's work; asleep when there was none.
pub fn turn<T: Thread>(t: &mut T, work: impl FnOnce(&mut T) -> bool) {
    t.poll();
    if !work(t) {
        t.sleep();
    }
}

/// The store's flash wait: the tasks polled until the 1 ms timer fires, asleep in between. Inside a poll it never
/// polls: it spins the 1 ms.
pub fn pause<T: Thread>(t: &mut T) {
    if t.in_poll() {
        t.spin();
        return;
    }
    t.arm();
    loop {
        t.poll();
        if t.ticked() {
            return;
        }
        t.sleep();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// A pretend main loop: the UI task draws on every poll; the timer fires after `tick_after` sleeps; `ui_waits`
    /// makes the UI task call the store's wait from inside its poll (the bug the belt catches).
    #[derive(Default)]
    struct Sim {
        log: Vec<&'static str>,
        polling: bool,
        armed: bool,
        sleeps_left: u32,
        tick_after: u32,
        draws: u32,
        spins: u32,
        ui_waits: bool,
    }

    impl Thread for Sim {
        fn poll(&mut self) {
            assert!(!self.polling, "a poll inside a poll");
            self.polling = true;
            self.log.push("poll");
            self.draws += 1;
            if self.ui_waits {
                pause(self);
            }
            self.polling = false;
        }
        fn sleep(&mut self) {
            self.log.push("sleep");
            if self.armed {
                self.sleeps_left = self.sleeps_left.saturating_sub(1);
            }
        }
        fn in_poll(&self) -> bool {
            self.polling
        }
        fn arm(&mut self) {
            self.log.push("arm");
            self.armed = true;
            self.sleeps_left = self.tick_after;
        }
        fn ticked(&self) -> bool {
            self.armed && self.sleeps_left == 0
        }
        fn spin(&mut self) {
            self.log.push("spin");
            self.spins += 1;
        }
    }

    /// SAFE-8.6: with no store work the loop polls, then sleeps; with work it goes straight back to polling.
    #[test]
    fn a_turn_sleeps_only_without_store_work() {
        let mut s = Sim::default();
        turn(&mut s, |_| false);
        assert_eq!(s.log, ["poll", "sleep"]);
        s.log.clear();
        turn(&mut s, |_| true);
        assert_eq!(s.log, ["poll"]);
    }

    /// SAFE-8.6: while a store write waits on the chip the UI task keeps being polled (it draws), once per wake,
    /// until the 1 ms timer fires; then the write goes on.
    #[test]
    fn the_ui_keeps_running_while_a_write_waits() {
        let mut s = Sim { tick_after: 3, ..Default::default() };
        let mut waits = 0;
        turn(&mut s, |t| {
            for _ in 0..5 {
                pause(t); // five busy polls of an erase
                waits += 1;
            }
            true
        });
        assert_eq!(waits, 5);
        // 1 poll before the work, then each wait: armed, 4 polls with 3 sleeps between them
        assert_eq!(s.draws, 1 + 5 * 4);
        assert_eq!(s.spins, 0);
        assert_eq!(s.log[..7], ["poll", "arm", "poll", "sleep", "poll", "sleep", "poll"]);
    }

    /// SAFE-8.6: a timer that has already fired by the first poll ends the wait after one poll: the tasks still
    /// get their turn, and the wait never sleeps past it.
    #[test]
    fn a_wait_polls_at_least_once() {
        let mut s = Sim { tick_after: 0, ..Default::default() };
        pause(&mut s);
        assert_eq!(s.log, ["arm", "poll"]);
    }

    /// SAFE-8.6: the runtime belt: a task that calls the store's wait from inside its poll spins the 1 ms instead
    /// of polling the tasks again (which would poll its own future inside itself).
    #[test]
    fn a_wait_inside_a_poll_spins_and_never_polls() {
        let mut s = Sim { tick_after: 1, ui_waits: true, ..Default::default() };
        turn(&mut s, |_| false);
        assert_eq!(s.log, ["poll", "spin", "sleep"]);
        assert_eq!(s.spins, 1);
    }
}

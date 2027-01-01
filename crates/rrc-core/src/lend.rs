//! Lets a part of the machine work on a thread of its own. Section 7.4 of DESIGN.md.
//!
//! Such a part takes orders from a log. `send` lends it to the thread together with the log, and the
//! machine goes on. Whoever needs the part itself calls `get`, which waits until every order is done
//! and takes it back. So the result is the same as without a thread.

use std::hint::spin_loop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

/// How often a side that waits looks again before it sleeps: some tenths of a millisecond. Waking a
/// thread takes longer than the time between two orders.
const SPINS: u32 = 40_000;
/// Orders that fit in a log before it must grow. A frame rarely has more.
const ROOM: usize = 0x1_0000;

/// Orders that wait.
pub trait Log: Default + Send {
    fn with_room() -> Self;
    fn is_empty(&self) -> bool;
    /// Moves everything out of `newer`, to the end.
    fn append(&mut self, newer: &mut Self);
}

impl<T: Send> Log for Vec<T> {
    fn with_room() -> Self {
        Self::with_capacity(ROOM)
    }

    fn is_empty(&self) -> bool {
        self.is_empty()
    }

    fn append(&mut self, newer: &mut Self) {
        self.append(newer);
    }
}

pub trait Worker: Send + 'static {
    type Log: Log;

    /// Carries out all orders, and leaves the log empty.
    fn work(&mut self, log: &mut Self::Log);
}

/// Where the part and its orders change hands.
struct Desk<T: Worker> {
    /// The part, while neither side has it.
    part: Option<Box<T>>,
    log: T::Log,
    /// Who sleeps, and so must be woken. Waking costs a call of the system.
    thread_sleeps: bool,
    machine_sleeps: bool,
    is_over: bool,
}

struct Shared<T: Worker> {
    desk: Mutex<Desk<T>>,
    /// For the thread: there are orders, or everything is over. For the machine: the part is back.
    orders: Condvar,
    done: Condvar,
    /// The thread has nothing left to do.
    idle: AtomicBool,
}

impl<T: Worker> Shared<T> {
    fn desk(&self) -> MutexGuard<'_, Desk<T>> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spin_while_idle_is(&self, idle: bool) {
        for _ in 0..SPINS {
            if self.idle.load(Ordering::Acquire) != idle {
                return;
            }
            spin_loop();
        }
    }

    /// What the thread does until everything is over.
    fn run(&self) {
        let _alarm = Alarm(self);
        let mut log = T::Log::with_room();
        let mut desk = self.desk();
        loop {
            if desk.is_over {
                return;
            }
            if desk.log.is_empty() {
                self.idle.store(true, Ordering::Release);
                if desk.machine_sleeps {
                    self.done.notify_one();
                }
                drop(desk);
                self.spin_while_idle_is(true);
                desk = self.desk();
                if desk.log.is_empty() && !desk.is_over {
                    desk.thread_sleeps = true;
                    let woken = self.orders.wait(desk);
                    desk = woken.unwrap_or_else(PoisonError::into_inner);
                    desk.thread_sleeps = false;
                }
            } else if let Some(mut part) = desk.part.take() {
                std::mem::swap(&mut desk.log, &mut log);
                drop(desk);
                part.work(&mut log);
                desk = self.desk();
                desk.part = Some(part);
            }
        }
    }

    fn take_back(&self) -> Box<T> {
        self.spin_while_idle_is(false);
        let mut desk = self.desk();
        loop {
            if desk.log.is_empty()
                && let Some(part) = desk.part.take()
            {
                return part;
            }
            assert!(!desk.is_over, "the thread has failed");
            desk.machine_sleeps = true;
            let woken = self.done.wait(desk);
            desk = woken.unwrap_or_else(PoisonError::into_inner);
            desk.machine_sleeps = false;
        }
    }
}

/// Tells the machine when the thread ends, or it would wait forever after a panic. Only tests go on after
/// one: the core that is released stops at once.
struct Alarm<'a, T: Worker>(&'a Shared<T>);

impl<T: Worker> Drop for Alarm<'_, T> {
    fn drop(&mut self) {
        self.0.desk().is_over = true;
        self.0.done.notify_one();
    }
}

pub struct Lent<T: Worker> {
    /// `None` while the thread has it.
    part: Option<Box<T>>,
    log: T::Log,
    shared: Arc<Shared<T>>,
    thread: Option<JoinHandle<()>>,
}

impl<T: Worker> Lent<T> {
    pub fn new(part: T) -> Self {
        let desk = Desk {
            part: None,
            log: T::Log::default(),
            thread_sleeps: false,
            machine_sleeps: false,
            is_over: false,
        };
        Self {
            part: Some(Box::new(part)),
            log: T::Log::default(),
            shared: Arc::new(Shared {
                desk: Mutex::new(desk),
                orders: Condvar::new(),
                done: Condvar::new(),
                idle: AtomicBool::new(true),
            }),
            thread: None,
        }
    }

    /// From now on `send` gives the work to a thread. If the system has none left, all stays here.
    pub fn start_thread(&mut self, name: &str) {
        self.log = T::Log::with_room();
        self.shared.desk().log = T::Log::with_room();
        let shared = Arc::clone(&self.shared);
        let builder = std::thread::Builder::new().name(name.to_owned());
        self.thread = builder.spawn(move || shared.run()).ok();
    }

    /// Without one, orders wait until somebody calls `send` or `get`.
    pub const fn has_thread(&self) -> bool {
        self.thread.is_some()
    }

    /// Where new orders go.
    pub const fn log(&mut self) -> &mut T::Log {
        &mut self.log
    }

    /// Lets the thread begin with the orders so far. Without a thread they are done here.
    pub fn send(&mut self) {
        if self.thread.is_none() {
            self.get();
            return;
        }
        let mut desk = self.shared.desk();
        if desk.log.is_empty() {
            std::mem::swap(&mut desk.log, &mut self.log);
        } else {
            desk.log.append(&mut self.log);
        }
        if self.part.is_some() {
            desk.part = self.part.take();
        }
        self.shared.idle.store(false, Ordering::Release);
        if desk.thread_sleeps {
            self.shared.orders.notify_one();
        }
    }

    /// The part, if nothing has to be done first.
    #[inline]
    pub fn at_rest(&mut self) -> Option<&mut T> {
        self.part.as_deref_mut().filter(|_| self.log.is_empty())
    }

    /// As `get`, for a part that is often asked for without new orders.
    #[inline]
    pub fn get_again(&mut self) -> &mut T {
        if self.at_rest().is_none() {
            self.get();
        }
        self.part.get_or_insert_with(|| self.shared.take_back())
    }

    /// The part, with every order done.
    pub fn get(&mut self) -> &mut T {
        let part = self.part.get_or_insert_with(|| self.shared.take_back());
        part.work(&mut self.log);
        part
    }
}

impl<T: Worker> Drop for Lent<T> {
    fn drop(&mut self) {
        self.shared.desk().is_over = true;
        self.shared.idle.store(false, Ordering::Release);
        self.shared.orders.notify_one();
        if let Some(thread) = self.thread.take() {
            // The thread cannot fail: a panic ends the whole program.
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Notes the orders that it gets.
    #[derive(Default)]
    struct Notes(Vec<u32>);

    impl Worker for Notes {
        type Log = Vec<u32>;

        fn work(&mut self, log: &mut Vec<u32>) {
            self.0.append(log);
        }
    }

    #[test]
    fn a_part_does_all_orders_in_order_wherever_it_is() {
        for has_thread in [false, true] {
            let mut notes = Lent::new(Notes::default());
            if has_thread {
                notes.start_thread("notes");
            }
            for order in 0..20_000 {
                notes.log().push(order);
                if order % 3 == 0 {
                    notes.send();
                }
                if order % 101 == 0 {
                    assert_eq!(notes.get().0.len(), order as usize + 1);
                }
                if order % 5_000 == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
            assert!(notes.get().0.iter().copied().eq(0..20_000));
        }
    }

    #[test]
    fn a_thread_ends_with_work_left() {
        for _ in 0..200 {
            let mut notes = Lent::new(Notes::default());
            notes.start_thread("notes");
            notes.log().push(1);
            notes.send();
        }
    }

    struct Fails;

    impl Worker for Fails {
        type Log = Vec<u32>;

        fn work(&mut self, log: &mut Vec<u32>) {
            assert!(log.is_empty(), "on purpose");
        }
    }

    #[test]
    #[should_panic(expected = "the thread has failed")]
    fn nobody_waits_for_a_thread_that_failed() {
        let mut fails = Lent::new(Fails);
        fails.start_thread("fails");
        fails.log().push(1);
        fails.send();
        fails.get();
    }
}

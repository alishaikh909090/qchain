//! What comes in for the node's one thread, in an order and an amount that strangers cannot spoil (AUDIT_PREP F64).
//!
//! Up to v0.33 every connection put its messages into one endless queue, first come, first served. So whoever sent faster than the node works
//! filled its memory, and votes stood behind the rubbish: 48 connections without a stake stopped a chain. Now
//!   - what active validators and the operator's own seeds send comes first, then the rest;
//!   - each connection may have only so much waiting. It is not read before some of that is done, so TCP makes the sender wait.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Messages and bytes of one connection that may wait. One message alone may be larger.
const STRANGER: (usize, usize) = (64, 512 << 10);
const FIRST: (usize, usize) = (2048, 32 << 20);

/// One connection's share.
#[derive(Default)]
pub struct Flow {
    waiting: Mutex<(usize, usize)>,
    room: Condvar,
    first: AtomicBool,
}

impl Flow {
    /// An active validator, or a node the operator named: comes first and may send more.
    pub fn set_first(&self, yes: bool) {
        if self.first.swap(yes, Relaxed) != yes {
            self.room.notify_all();
        }
    }
    pub fn is_first(&self) -> bool {
        self.first.load(Relaxed)
    }
    /// Wait until there is room for a message of so many bytes.
    pub fn enter(self: &Arc<Self>, bytes: usize) -> Ticket {
        let mut w = self.waiting.lock().unwrap();
        loop {
            let (msgs, most) = if self.is_first() { FIRST } else { STRANGER };
            if w.0 == 0 || (w.0 < msgs && w.1 + bytes <= most) {
                break;
            }
            w = self.room.wait(w).unwrap();
        }
        w.0 += 1;
        w.1 += bytes;
        Ticket(self.clone(), bytes)
    }
}

/// The room a message takes, until it is dropped: after the node is done with the message.
pub struct Ticket(Arc<Flow>, usize);
impl Drop for Ticket {
    fn drop(&mut self) {
        let mut w = self.0.waiting.lock().unwrap();
        w.0 -= 1;
        w.1 -= self.1;
        self.0.room.notify_one();
    }
}

struct Queues<T> {
    first: VecDeque<(T, Option<Ticket>)>,
    /// questions of the HTTP API; not many at once (`http::AT_ONCE`)
    api: VecDeque<(T, Option<Ticket>)>,
    rest: VecDeque<(T, Option<Ticket>)>,
    api_next: bool,
    doors: usize,
    open: bool,
}

type Shared<T> = Arc<(Mutex<Queues<T>>, Condvar)>;

/// The sending half.
pub struct Door<T>(Shared<T>);
/// The receiving half.
pub struct Inbox<T>(Shared<T>);

#[derive(Debug, PartialEq)]
pub enum Nothing {
    Yet,
    /// nobody is left who could send
    Ever,
}
/// The node is gone.
#[derive(Debug)]
pub struct Closed;

pub fn inbox<T>() -> (Door<T>, Inbox<T>) {
    let s = Arc::new((
        Mutex::new(Queues {
            first: VecDeque::new(),
            api: VecDeque::new(),
            rest: VecDeque::new(),
            api_next: true,
            doors: 1,
            open: true,
        }),
        Condvar::new(),
    ));
    (Door(s.clone()), Inbox(s))
}

impl<T> Door<T> {
    fn put(&self, f: impl FnOnce(&mut Queues<T>)) -> Result<(), Closed> {
        let mut q = self.0.0.lock().unwrap();
        if !q.open {
            return Err(Closed);
        }
        f(&mut q);
        self.0.1.notify_one();
        Ok(())
    }
    /// Of a connection that sends `flow`, in its turn.
    pub fn send(&self, x: T, flow: &Flow, t: Option<Ticket>) -> Result<(), Closed> {
        let first = flow.is_first();
        self.put(|q| if first { &mut q.first } else { &mut q.rest }.push_back((x, t)))
    }
    /// Before everything of strangers.
    pub fn send_first(&self, x: T) -> Result<(), Closed> {
        self.put(|q| q.first.push_back((x, None)))
    }
    pub fn send_api(&self, x: T) -> Result<(), Closed> {
        self.put(|q| q.api.push_back((x, None)))
    }
}

impl<T> Clone for Door<T> {
    fn clone(&self) -> Self {
        self.0.0.lock().unwrap().doors += 1;
        Door(self.0.clone())
    }
}
impl<T> Drop for Door<T> {
    fn drop(&mut self) {
        if let Ok(mut q) = self.0.0.lock() {
            q.doors -= 1;
        }
        self.0.1.notify_one();
    }
}

impl<T> Inbox<T> {
    /// The next one. Its ticket is to be dropped when the work for it is done.
    pub fn next(&self, wait: Duration) -> Result<(T, Option<Ticket>), Nothing> {
        let until = Instant::now() + wait;
        let mut q = self.0.0.lock().unwrap();
        loop {
            if let Some(x) = q.first.pop_front() {
                return Ok(x);
            }
            // the two others take turns
            q.api_next = !q.api_next;
            let x = match q.api_next {
                true => q.api.pop_front().or_else(|| q.rest.pop_front()),
                false => q.rest.pop_front().or_else(|| q.api.pop_front()),
            };
            if let Some(x) = x {
                return Ok(x);
            }
            if q.doors == 0 {
                return Err(Nothing::Ever);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Nothing::Yet);
            }
            q = self.0.1.wait_timeout(q, left).unwrap().0;
        }
    }
}

impl<T> Drop for Inbox<T> {
    fn drop(&mut self) {
        let mut q = self.0.0.lock().unwrap();
        q.open = false;
        let old = (
            std::mem::take(&mut q.first),
            std::mem::take(&mut q.api),
            std::mem::take(&mut q.rest),
        );
        drop(q);
        drop(old); // their tickets wake whoever waits for room
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::thread;

    const NOW: Duration = Duration::ZERO;

    #[test]
    fn validators_come_first_and_the_rest_takes_turns() {
        let (d, i) = inbox();
        let (val, str) = (Arc::new(Flow::default()), Arc::new(Flow::default()));
        val.set_first(true);
        for k in 0..3 {
            d.send(100 + k, &str, None).unwrap();
        }
        d.send_api(200).unwrap();
        d.send_api(201).unwrap();
        d.send(1, &val, None).unwrap();
        d.send_first(2).unwrap();
        let mut got = vec![];
        while let Ok((x, _)) = i.next(NOW) {
            got.push(x);
        }
        assert_eq!(&got[..2], [1, 2]);
        let (api, rest): (Vec<_>, Vec<_>) = got[2..].iter().partition(|x| **x >= 200);
        assert_eq!((api, rest), (vec![200, 201], vec![100, 101, 102]));
        // neither waits for the other to be empty
        assert!(got[2..5].contains(&200) && got[2..4].contains(&100));
        assert_eq!(i.next(NOW).err(), Some(Nothing::Yet));
        drop(d);
        assert_eq!(i.next(NOW).err(), Some(Nothing::Ever));
    }

    /// Whoever sends more than the node does is made to wait, and nobody else is.
    #[test]
    fn one_connection_cannot_fill_the_queue() {
        let (d, i) = inbox();
        let flow = Arc::new(Flow::default());
        let sent = Arc::new(AtomicUsize::new(0));
        let t = thread::spawn({
            let (d, flow, sent) = (d.clone(), flow.clone(), sent.clone());
            move || {
                for k in 0..500 {
                    let t = flow.enter(100);
                    d.send(k, &flow, Some(t)).unwrap();
                    sent.fetch_add(1, Relaxed);
                }
            }
        });
        thread::sleep(Duration::from_millis(200));
        assert_eq!(sent.load(Relaxed), STRANGER.0);
        // somebody else is not held up
        let other = Arc::new(Flow::default());
        let t2 = other.enter(5 << 20); // larger than all it may have, but alone
        d.send(9999, &other, Some(t2)).unwrap();
        // a message that is still worked on counts
        let (x, held) = i.next(NOW).unwrap();
        assert_eq!(x, 0);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(sent.load(Relaxed), STRANGER.0);
        drop(held);
        let mut n = 1;
        while n < 501 {
            i.next(Duration::from_secs(5)).unwrap();
            n += 1;
        }
        t.join().unwrap();
        assert_eq!(*flow.waiting.lock().unwrap(), (0, 0));
    }

    #[test]
    fn bytes_count_too() {
        let flow = Arc::new(Flow::default());
        let a = flow.enter(400 << 10);
        let f = flow.clone();
        let t = thread::spawn(move || drop(f.enter(200 << 10)));
        thread::sleep(Duration::from_millis(100));
        assert!(!t.is_finished());
        flow.set_first(true); // it became a validator meanwhile
        t.join().unwrap();
        drop(a);
    }

    #[test]
    fn a_node_that_ends_lets_everybody_go() {
        let (d, i) = inbox();
        let flow = Arc::new(Flow::default());
        let t = thread::spawn(move || {
            loop {
                let t = flow.enter(1);
                if d.send(0, &flow, Some(t)).is_err() {
                    return;
                }
            }
        });
        thread::sleep(Duration::from_millis(50));
        drop(i);
        t.join().unwrap();
    }
}

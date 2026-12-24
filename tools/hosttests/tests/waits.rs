//! Drivers' waits (src/nt/ntos/ke.rs) on real threads: a wait for all of
//! several objects takes every one or changes none. Each thread is a CPU, with
//! a clock of its own that a wait's pauses move on, so timeouts take no time.

use hosttests::nt::ntos::{ke::*, STATUS_SUCCESS, STATUS_TIMEOUT};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

const ALL: u32 = 0;
const ANY: u32 = 1;
const NOTIFICATION: u32 = 0;
const SYNCHRONIZATION: u32 = 1;

/// A dispatcher object in a driver's memory (a KMUTANT is the largest).
#[repr(C, align(16))]
struct Object(std::cell::UnsafeCell<[u8; 0x40]>);
unsafe impl Sync for Object {}

impl Object {
    fn new(init: impl FnOnce(*mut u8)) -> Self {
        let o = Object(std::cell::UnsafeCell::new([0; 0x40]));
        init(o.at());
        o
    }
    fn event(kind: u32, on: bool) -> Self {
        Self::new(|p| KeInitializeEvent(p, kind, on as u8))
    }
    fn semaphore(count: i32, limit: i32) -> Self {
        Self::new(|p| KeInitializeSemaphore(p, count, limit))
    }
    fn mutex() -> Self {
        Self::new(|p| KeInitializeMutex(p, 0))
    }
    /// KTIMER of type 9, as dpc.rs makes and fires one.
    fn synchronization_timer(on: bool) -> Self {
        Self::event(9, on)
    }
    fn at(&self) -> *mut u8 {
        self.0.get() as *mut u8
    }
    fn state(&self) -> i32 {
        KeReadStateEvent(self.at())
    }
    /// All of it: the state, a mutex's owner, the rest.
    fn bytes(&self) -> [u8; 0x40] {
        unsafe { self.at().cast::<[u8; 0x40]>().read() }
    }
}

fn wait(objs: &[&Object], kind: u32, ms: Option<i64>) -> i32 {
    let objs: Vec<*mut u8> = objs.iter().map(|o| o.at()).collect();
    let due = ms.map(|ms| -ms * 10_000);
    let due = due.as_ref().map_or(std::ptr::null(), |d| d as *const i64);
    KeWaitForMultipleObjects(objs.len() as u32, objs.as_ptr(), kind, 0, 0, 0, due, std::ptr::null_mut())
}

/// Run `f` for each of `n` threads; a wait that never ends fails the test.
fn on_threads(n: usize, f: impl Fn(usize) + Send + Sync + 'static) {
    let f = Arc::new(f);
    let (done, ended) = mpsc::channel();
    let threads: Vec<_> = (0..n)
        .map(|i| {
            let (f, done) = (f.clone(), done.clone());
            std::thread::spawn(move || {
                f(i);
                let _ = done.send(());
            })
        })
        .collect();
    drop(done);
    for _ in 0..n {
        match ended.recv_timeout(Duration::from_secs(30)) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("no progress: threads wait for each other"),
            Err(mpsc::RecvTimeoutError::Disconnected) => break, // one panicked: join says so
        }
    }
    for t in threads {
        t.join().unwrap();
    }
}

#[test]
fn all_timed_out_changes_nothing() {
    let objs = [
        Object::event(SYNCHRONIZATION, true),
        Object::event(NOTIFICATION, true),
        Object::semaphore(1, 5),
        Object::semaphore(3, 5),
        Object::mutex(),
        Object::mutex(), // held by this thread already
        Object::synchronization_timer(true),
    ];
    assert_eq!(KeWaitForSingleObject(objs[5].at(), 0, 0, 0, std::ptr::null()), STATUS_SUCCESS);
    let never = Object::event(NOTIFICATION, false);
    let before: Vec<_> = objs.iter().map(|o| o.bytes()).collect();
    // Wherever the missing one stands, and whether it may wait or only look.
    for at in 0..=objs.len() {
        for ms in [0, 20] {
            let mut list: Vec<_> = objs.iter().collect();
            list.insert(at, &never);
            assert_eq!(wait(&list, ALL, Some(ms)), STATUS_TIMEOUT);
            for (i, (o, b)) in objs.iter().zip(&before).enumerate() {
                assert_eq!(o.bytes(), *b, "object {i}, the missing one at {at}, {ms} ms");
            }
        }
    }
    // With it, each is taken once.
    KeSetEvent(never.at(), 0, 0);
    let list: Vec<_> = objs.iter().chain([&never]).collect();
    assert_eq!(wait(&list, ALL, Some(0)), STATUS_SUCCESS);
    assert_eq!(objs.each_ref().map(|o| o.state()), [0, 1, 0, 2, 0, -1, 0]);
}

/// While one thread waits for A and B, with only A signalled, another can
/// have A.
#[test]
fn all_holds_nothing_while_it_waits() {
    let objs = Arc::new([Object::event(SYNCHRONIZATION, true), Object::event(SYNCHRONIZATION, false)]);
    let looked = Arc::new(AtomicU32::new(0));
    on_threads(2, move |i| {
        let [a, b] = &*objs;
        if i == 0 {
            // Give the other time to wait, then take A from under it.
            while looked.load(Ordering::Acquire) == 0 {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(wait(&[a], ANY, Some(0)), 0, "A is held by a wait that isn't over");
            KeSetEvent(b.at(), 0, 0);
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(b.state(), 1, "B was taken without A");
            KeSetEvent(a.at(), 0, 0);
        } else {
            looked.store(1, Ordering::Release);
            assert_eq!(wait(&[a, b], ALL, None), STATUS_SUCCESS);
            assert_eq!((a.state(), b.state()), (0, 0));
        }
    });
}

/// Threads that want the same objects, named in different orders, some
/// giving up and some wanting only one: all go on, nobody has what another
/// has, and at the end every signal is there again.
#[test]
fn contended_waits_make_progress() {
    const ROUNDS: usize = 20_000;
    struct Shared {
        objs: [Object; 4],
        holders: [AtomicU32; 4],
    }
    let s = Arc::new(Shared {
        objs: [
            Object::event(SYNCHRONIZATION, true),
            Object::semaphore(1, 1),
            Object::mutex(),
            Object::synchronization_timer(true),
        ],
        holders: Default::default(),
    });
    let shared = s.clone();
    on_threads(6, move |i| {
        let s = &*shared;
        let held = |which: usize| assert_eq!(s.holders[which].fetch_add(1, Ordering::AcqRel), 0, "object {which} has two holders");
        let give = |which: usize| {
            s.holders[which].fetch_sub(1, Ordering::AcqRel);
            let o = s.objs[which].at();
            match which {
                0 => assert_eq!(KeSetEvent(o, 0, 0), 0),
                1 => assert_eq!(KeReleaseSemaphore(o, 0, 1, 0), 0),
                2 => assert_eq!(KeReleaseMutex(o, 0), 0),
                _ => assert_eq!(set_signal(o, 1), 0), // as dpc.rs fires it
            }
        };
        let mut order = [0, 1, 2, 3];
        order.rotate_left(i % 4);
        if i % 2 == 1 {
            order.reverse();
        }
        let list = order.map(|w| &s.objs[w]);
        for round in 0..ROUNDS {
            if i == 5 {
                // Any one of them.
                let got = order[wait(&list, ANY, None) as usize];
                held(got);
                give(got);
                continue;
            }
            let ms = (i == 4 || round % 8 == 0).then_some(2);
            match wait(&list, ALL, ms) {
                STATUS_SUCCESS => {
                    order.iter().for_each(|&w| held(w));
                    order.iter().for_each(|&w| give(w));
                }
                st => assert_eq!((st, ms), (STATUS_TIMEOUT, Some(2))),
            }
        }
    });
    assert_eq!(s.objs.each_ref().map(|o| o.state()), [1; 4]);
}

#[test]
fn any_takes_the_first_signalled_only() {
    let objs = [
        Object::event(SYNCHRONIZATION, false),
        Object::semaphore(2, 2),
        Object::event(SYNCHRONIZATION, true),
        Object::mutex(),
    ];
    let list: Vec<_> = objs.iter().collect();
    let mut seen = Vec::new();
    for _ in 0..5 {
        seen.push((wait(&list, ANY, Some(5)), objs.each_ref().map(|o| o.state())));
    }
    assert_eq!(seen, [
        (1, [0, 1, 1, 1]),
        (1, [0, 0, 1, 1]),
        (2, [0, 0, 0, 1]),
        (3, [0, 0, 0, 0]),
        (3, [0, 0, 0, -1]), // its owner has it again
    ]);
    let objs = [Object::event(SYNCHRONIZATION, false), Object::semaphore(0, 1)];
    assert_eq!(wait(&[&objs[0], &objs[1]], ANY, Some(5)), STATUS_TIMEOUT);
}

/// One signal is enough for an object named twice, as on Windows, which
/// looks at each and then takes each; a count never goes below 0.
#[test]
fn all_with_one_named_twice() {
    let (e, one, two, m) = (Object::event(SYNCHRONIZATION, true), Object::semaphore(1, 4), Object::semaphore(3, 4), Object::mutex());
    assert_eq!(wait(&[&e, &e, &one, &one, &two, &two, &m, &m], ALL, Some(5)), STATUS_SUCCESS);
    assert_eq!([&e, &one, &two, &m].map(|o| o.state()), [0, 0, 1, -1]);
}

#[test]
fn semaphore_stays_within_its_limit() {
    let s = Object::semaphore(2, 3);
    assert_eq!(KeReleaseSemaphore(s.at(), 0, 2, 0), 2);
    assert_eq!(s.state(), 2);
    assert_eq!(KeReleaseSemaphore(s.at(), 0, i32::MAX, 0), 2);
    assert_eq!(s.state(), 2);
    assert_eq!(KeReleaseSemaphore(s.at(), 0, 1, 0), 2);
    assert_eq!(s.state(), 3);
}

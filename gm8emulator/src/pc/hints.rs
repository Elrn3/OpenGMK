//! Tells Android how much work each picture is, so that it keeps the processor fast enough.
//!
//! The small PC works in short bursts and waits in between. From outside that looks as if there wasn't much to do, so
//! the processor would be slowed down to save power, and pictures that are more work than others would come too late.
//! Android 13 and later can be told about that. Everywhere else it just stays as it is.

use std::time::Duration;

/// Which part of a picture's time the heaviest of the last ones should take
#[cfg(target_os = "android")]
const PART: f64 = 0.8;

/// How many pictures count for that: those of about half a second. Every few of them, some are more work than the
/// others, because the program decodes the next piece of its music then. Those shouldn't be too late either.
#[cfg(target_os = "android")]
const PICTURES: usize = 25;

#[cfg(target_os = "android")]
pub struct Hints {
    session: *mut libc::c_void,
    set_target: unsafe extern "C" fn(*mut libc::c_void, i64) -> libc::c_int,
    report: unsafe extern "C" fn(*mut libc::c_void, i64) -> libc::c_int,
    close: unsafe extern "C" fn(*mut libc::c_void),
    /// How long a picture's work should take, in nanoseconds
    target: i64,
    /// How long it took for the last ones, and where the next one goes
    last: [i64; PICTURES],
    next: usize,
}

#[cfg(target_os = "android")]
impl Hints {
    /// For the thread that this is called on, if the system can do it
    pub fn new() -> Option<Self> {
        use libc::{c_int, c_void};
        use std::mem::transmute;

        type Get = unsafe extern "C" fn() -> *mut c_void;
        type Create = unsafe extern "C" fn(*mut c_void, *const c_int, usize, i64) -> *mut c_void;
        // For 50 pictures a second. `report` changes it if there are more or fewer.
        let target = (20e6 * PART) as i64;
        // The functions have these types since they exist (android/performance_hint.h)
        unsafe {
            let library = libc::dlopen(b"libandroid.so\0".as_ptr().cast(), libc::RTLD_NOW);
            if library.is_null() {
                return None
            }
            let find = |name: &[u8]| {
                let function = libc::dlsym(library, name.as_ptr().cast());
                (!function.is_null()).then_some(function)
            };
            let get: Get = transmute(find(b"APerformanceHint_getManager\0")?);
            let create: Create = transmute(find(b"APerformanceHint_createSession\0")?);
            let set_target = transmute(find(b"APerformanceHint_updateTargetWorkDuration\0")?);
            let report = transmute(find(b"APerformanceHint_reportActualWorkDuration\0")?);
            let close = transmute(find(b"APerformanceHint_closeSession\0")?);
            let manager = get();
            if manager.is_null() {
                return None
            }
            let thread = libc::gettid();
            let session = create(manager, &thread, 1, target);
            let last = [0; PICTURES];
            (!session.is_null()).then_some(Self { session, set_target, report, close, target, last, next: 0 })
        }
    }

    /// The last picture took this much work, and there's `time` for each
    pub fn report(&mut self, work: Duration, time: Duration) {
        self.last[self.next] = work.as_nanos() as i64;
        self.next = (self.next + 1) % PICTURES;
        let heaviest = self.last.iter().fold(1, |most, work| most.max(*work));
        let target = (time.as_nanos() as f64 * PART) as i64;
        unsafe {
            // (It's not the same each time, but nearly)
            if target > 0 && (target - self.target).abs() > self.target / 10 {
                self.target = target;
                (self.set_target)(self.session, target);
            }
            (self.report)(self.session, heaviest);
        }
    }
}

#[cfg(target_os = "android")]
impl Drop for Hints {
    fn drop(&mut self) {
        unsafe { (self.close)(self.session) }
    }
}

#[cfg(not(target_os = "android"))]
pub struct Hints;

#[cfg(not(target_os = "android"))]
impl Hints {
    pub fn new() -> Option<Self> {
        None
    }

    pub fn report(&mut self, _: Duration, _: Duration) {}
}

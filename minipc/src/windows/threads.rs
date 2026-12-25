//! Threads, what they can wait for, and the PC's time.
//!
//! The PC has one processor and a clock of its own, which goes on by what the threads do: every instruction takes the
//! same time, and when all threads wait, the clock skips to when the first of them goes on. So what a program does
//! doesn't depend on how fast the real computer is, and threads always take turns at the same places. The front end
//! keeps the clock from running ahead of the real time (`Host::wait`), and lets it skip what the real computer was too
//! slow for (`Host::poll`).
//!
//! A game's main thread waits for the next frame by looking at the clock over and over. That would be hard work for
//! nothing, so after a few times each look takes longer (see `look`), and other threads can run then.

use super::{functions, Pc, Reply, Then, Event, THREAD_END, error, files, pe::ThreadData, Frame};
use crate::cpu::{Context, EBX, ESP, FS};
use std::collections::HashMap;

const MICROSECOND: u64 = 1000;
pub(super) const MILLISECOND: u64 = 1_000_000;
const FOREVER: u64 = u64::MAX;

/// How long an instruction takes, in nanoseconds
const INSTRUCTION: u64 = 2;
/// The same for threads that work in the background, such as one that decodes music. They have to spread their work
/// over several frames, or else the frame that it falls into would take too long on slower devices.
const BACKGROUND_INSTRUCTION: u64 = 8;
/// If there's no new picture for this long, the game is loading something, and nothing is in the background any more
const LOADING: u64 = 100 * MILLISECOND;
/// How long the main thread can run while others could as well, and how long one of those can in between
const MAIN_TURN: u64 = 4 * MILLISECOND;
const OTHER_TURN: u64 = MILLISECOND;
/// How long the PC was on when the program started
const SINCE_BOOT: u64 = 100_000 * MILLISECOND;
/// Threads of this priority always go first
const TIME_CRITICAL: i32 = 15;

/// Where things are in a thread's block (the TEB, and some room after it)
pub(super) mod block {
    pub const EXCEPTIONS: u32 = 0;
    pub const LAST_ERROR: u32 = 0x34;
    /// The values from TlsSetValue and FlsSetValue
    pub const VALUES: u32 = 0x1000;
    pub const FIBER_VALUES: u32 = 0x3000;
    pub const SIZE: u32 = 0x4000;
}
const VALUES: usize = 0x800;
const FIBER_VALUES: usize = 0x400;

/// What a wait can end with
const TIMEOUT: u32 = 258;
const FAILED: u32 = u32::MAX;

/// Something that handles are for
pub(super) enum Object {
    Event { manual: bool, set: bool },
    /// The thread that has it, and how many times
    Mutex { owner: u32, count: u32 },
    Semaphore { count: u32, most: u32 },
    Timer { manual: bool, set: bool, due: u64, period: u64 },
    /// How it ended
    Thread { id: u32, ended: Option<u32> },
    File(files::OpenFile),
    Search(files::Search),
    /// A file's contents
    Mapping(Vec<u8>),
    /// Where the program writes what it does, if somebody wants to know
    Console,
}

struct Handle {
    object: Object,
    /// How many times it has to be closed
    uses: u32,
}

/// What a thread waits for
pub(super) enum What {
    /// Only for the time to pass
    Time,
    /// A critical section
    Section(u32),
    /// One of these handles, or all of them
    Handles(Vec<u32>, bool),
    /// A message for its windows, or one of these handles
    Message(Vec<u32>),
}

pub(super) struct Wait {
    pub what: What,
    pub until: u64,
    pub then: Then,
}

enum State {
    Ready,
    /// Where the return address of the function that waits is, and how many arguments it has
    Waiting(Wait, u32, u8),
    /// The wait is over, with this result
    Woken(Then, u32, u32, u8),
}

struct Thread {
    id: u32,
    handle: u32,
    /// The registers, while it doesn't run
    context: Context,
    block: u32,
    stack: u32,
    frames: Vec<Frame>,
    state: State,
    priority: i32,
    /// How many times it was suspended
    suspended: u32,
    /// The number of its last turn, or of when it began to wait
    turn: u64,
}

/// How the main thread waits for the next frame
#[derive(Default)]
struct Looking {
    /// How often it looked in a row
    times: u32,
    /// The number of instructions at the last time
    last: u64,
    /// When it stopped looking before each of the last two pictures, and since the last one
    ends: [u64; 2],
    end: Option<u64>,
}

#[derive(Default)]
pub(super) struct Threads {
    /// The first one is the main thread
    list: Vec<Thread>,
    current: usize,
    /// The thread that ran last is gone
    ended: bool,
    /// Another thread may have to run now
    pub switch: bool,
    /// Nanoseconds since the start, when the processor had done `counted` instructions
    time: u64,
    counted: u64,
    /// How long an instruction takes in this turn
    cost: u64,
    /// How long the main thread has run since another one did
    main_time: u64,
    turns: u64,
    last_id: u32,
    looking: Looking,
    last_picture: u64,
    /// Up to when the front end has let time pass
    waited: u64,
    polled: u64,
    handles: Vec<Option<Handle>>,
    names: HashMap<String, u32>,
    /// Which of the values that each thread has are given out
    values: Vec<bool>,
    /// The functions that get such a value when its thread ends
    fiber_values: Vec<Option<u32>>,
    process_block: u32,
}

impl Threads {
    /// The calls to the program that Windows functions wait for in this thread
    pub fn frames(&mut self) -> &mut Vec<Frame> {
        &mut self.list[self.current].frames
    }

    pub fn current_id(&self) -> u32 {
        self.list[self.current].id
    }

    pub fn is_main(&self) -> bool {
        self.current == 0
    }

    /// The number, state and registers of each thread. `now` has those of the one that runs.
    pub fn describe<'a>(&'a self, now: &'a Context) -> Vec<(u32, String, &'a Context)> {
        let state = |thread: &Thread| match &thread.state {
            _ if thread.suspended > 0 => "suspended".into(),
            State::Ready | State::Woken(..) => "ready".into(),
            State::Waiting(wait, ..) => match &wait.what {
                What::Time => "waits for the time".into(),
                What::Section(at) => format!("waits for the critical section at {:x}", at),
                What::Handles(handles, _) => format!("waits for {:x?}", handles),
                What::Message(_) => "waits for a message".into(),
            },
        };
        let context = |n: usize| if n == self.current { now } else { &self.list[n].context };
        self.list.iter().enumerate().map(|(n, thread)| (thread.id, state(thread), context(n))).collect()
    }

    fn handle(&self, handle: u32) -> Option<&Handle> {
        self.handles.get((handle.checked_sub(FIRST_HANDLE)? / 4) as usize)?.as_ref().filter(|_| handle % 4 == 0)
    }

    pub fn object(&mut self, handle: u32) -> Option<&mut Object> {
        let place = self.handles.get_mut((handle.checked_sub(FIRST_HANDLE)? / 4) as usize)?;
        place.as_mut().filter(|_| handle % 4 == 0).map(|handle| &mut handle.object)
    }

    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.handles.iter().flatten().map(|handle| &handle.object)
    }

    pub fn add_object(&mut self, object: Object) -> u32 {
        let free = self.handles.iter().position(|handle| handle.is_none());
        let place = free.unwrap_or_else(|| {
            self.handles.push(None);
            self.handles.len() - 1
        });
        self.handles[place] = Some(Handle { object, uses: 1 });
        FIRST_HANDLE + 4 * place as u32
    }

    pub fn close(&mut self, handle: u32) -> bool {
        // (The current process and thread)
        if handle >= u32::MAX - 1 {
            return true
        }
        let place = (handle.wrapping_sub(FIRST_HANDLE) / 4) as usize;
        match self.handles.get_mut(place) {
            Some(slot @ Some(_)) => {
                let uses = slot.as_mut().map_or(0, |handle| {
                    handle.uses -= 1;
                    handle.uses
                });
                if uses == 0 {
                    *slot = None;
                    self.names.retain(|_, &mut named| named != handle);
                }
                true
            },
            _ => false,
        }
    }

    /// Whether a thread doesn't have to wait for this
    fn is_free(&self, handle: u32, thread: u32) -> bool {
        match self.handle(handle).map(|handle| &handle.object) {
            Some(Object::Event { set, .. }) | Some(Object::Timer { set, .. }) => *set,
            Some(Object::Mutex { owner, .. }) => *owner == 0 || *owner == thread,
            Some(Object::Semaphore { count, .. }) => *count > 0,
            Some(Object::Thread { ended, .. }) => ended.is_some(),
            _ => true,
        }
    }

    /// The thread has got what it waited for
    fn take(&mut self, handle: u32, thread: u32) {
        match self.object(handle) {
            Some(Object::Event { manual: false, set }) | Some(Object::Timer { manual: false, set, .. }) => *set = false,
            Some(Object::Mutex { owner, count }) => {
                *owner = thread;
                *count += 1;
            },
            Some(Object::Semaphore { count, .. }) => *count -= 1,
            _ => (),
        }
    }
}

const FIRST_HANDLE: u32 = 0x100;

impl Pc {
    /// The time in nanoseconds since the program started
    pub fn now(&self) -> u64 {
        self.threads.time + (self.cpu.count - self.threads.counted) * self.threads.cost
    }

    /// Adds the time that the last instructions took
    fn count_time(&mut self) {
        let now = self.now();
        let threads = &mut self.threads;
        if threads.current == 0 {
            threads.main_time += now - threads.time;
        }
        self.set_time(now);
    }

    fn set_time(&mut self, now: u64) {
        self.threads.time = now;
        self.threads.counted = self.cpu.count;
        // The processor counts one tick for each instruction by itself
        self.cpu.ticks = ((SINCE_BOOT + now) / INSTRUCTION).wrapping_sub(self.cpu.count);
    }

    /// Something else takes this long
    pub(super) fn take_time(&mut self, nanoseconds: u64) {
        let now = self.now() + nanoseconds;
        self.set_time(now);
    }

    pub(super) fn time_since_boot(&self) -> u64 {
        SINCE_BOOT + self.now()
    }

    pub(super) fn start_main_thread(&mut self) {
        let program = &self.modules[0];
        let (entry, base, stack) = (program.entry, program.base, program.stack);
        let block = self.pages(0x1000);
        for (at, value) in [(8, base), (0x18, super::heap::PROCESS_HEAP), (0x64, 1), (0xa4, 6), (0xa8, 1)] {
            self.cpu.memory.set(block + at, value);
        }
        self.threads.process_block = block;
        self.threads.cost = INSTRUCTION;
        // Some more room than it asks for: what's below isn't guarded
        let thread = self.new_thread(entry, 0, stack.max(0x40_0000));
        self.threads.list.push(thread);
        std::mem::swap(&mut self.cpu.now, &mut self.threads.list[0].context);
        // Functions that want to know when the program starts
        let calls = self.start_calls(0, 1);
        if !calls.is_empty() {
            let esp = self.cpu.now.regs[ESP] - 4;
            self.cpu.memory.set(esp, entry);
            let reply = self.call_all(calls.into_iter(), 0);
            self.answer(reply, esp, 0);
        }
    }

    /// The calls that a module wants when it's loaded (1) or unloaded (0), or a thread starts (2) or ends (3), apart
    /// from the one to its DllMain
    pub(super) fn start_calls(&self, module: usize, reason: u32) -> Vec<(u32, Vec<u32>)> {
        let module = &self.modules[module];
        let Some(ThreadData { callbacks, .. }) = module.thread_data.filter(|data| data.callbacks != 0) else {
            return Vec::new()
        };
        let functions = (0..).map(|n| self.cpu.memory.u32(callbacks + 4 * n)).take_while(|&function| function != 0);
        functions.map(|function| (function, vec![module.base, reason, 0])).collect()
    }

    fn new_thread(&mut self, start: u32, parameter: u32, size: u32) -> Thread {
        let size = (size + 0xffff) & !0xffff;
        let (block, stack) = (self.pages(block::SIZE), self.pages(size));
        self.threads.last_id += 4;
        let id = self.threads.last_id;
        // Copies of the data that every thread has its own of
        let mut copies = Vec::new();
        for data in self.modules.iter().filter_map(|module| module.thread_data).collect::<Vec<_>>() {
            let copy = self.allocate_zeroed(data.length + data.zeros + 16);
            self.cpu.memory.copy(data.start, copy, data.length as usize);
            self.cpu.memory.set(data.index, copies.len() as u32);
            copies.push(copy);
        }
        let list = if copies.is_empty() { 0 } else { self.allocate(4 * copies.len() as u32) };
        let memory = &mut self.cpu.memory;
        for (n, copy) in (0..).zip(copies) {
            memory.set(list + 4 * n, copy);
        }
        let top = stack + size;
        let fields = [
            (block::EXCEPTIONS, u32::MAX),
            (4, top),
            (8, stack),
            (0x18, block),
            (0x20, super::kernel::PROCESS_ID),
            (0x24, id),
            (0x2c, list),
            (0x30, self.threads.process_block),
        ];
        for (at, value) in fields {
            memory.set(block + at, value);
        }
        let mut context = Context::default();
        context.fpu.set_control(crate::cpu::DOUBLE);
        context.regs[FS] = block;
        context.regs[EBX] = self.threads.process_block;
        context.regs[ESP] = top - 64;
        context.eip = start;
        memory.set(top - 64, THREAD_END);
        memory.set(top - 60, parameter);
        self.threads.turns += 1;
        Thread {
            id,
            handle: 0,
            context,
            block,
            stack,
            frames: Vec::new(),
            state: State::Ready,
            priority: 0,
            suspended: 0,
            turn: self.threads.turns,
        }
    }

    /// The thread that runs has come to its end
    pub(super) fn end_thread(&mut self, code: u32) -> Reply {
        if self.threads.is_main() {
            return Reply::End(Event::Ended(code))
        }
        let mut calls: Vec<_> = (0..self.modules.len()).flat_map(|module| self.start_calls(module, 3)).collect();
        let block = self.cpu.now.regs[FS];
        for (n, destroy) in (0..).zip(&self.threads.fiber_values) {
            let value = self.cpu.memory.u32(block + block::FIBER_VALUES + 4 * n);
            if let (Some(destroy @ 1..), 1..) = (*destroy, value) {
                calls.push((destroy, vec![value]));
            }
        }
        match self.call_all(calls.into_iter(), 0) {
            Reply::Call(function, arguments, then) => {
                let then: Then = Box::new(move |pc, value| {
                    let reply = then(pc, value);
                    pc.finish_thread(reply, code)
                });
                Reply::Call(function, arguments, then)
            },
            reply => self.finish_thread(reply, code),
        }
    }

    /// Goes on with the calls at the end of a thread, and then takes it away
    fn finish_thread(&mut self, reply: Reply, code: u32) -> Reply {
        if let Reply::Call(function, arguments, then) = reply {
            let then: Then = Box::new(move |pc, value| {
                let reply = then(pc, value);
                pc.finish_thread(reply, code)
            });
            return Reply::Call(function, arguments, then)
        }
        let thread = self.threads.list.remove(self.threads.current);
        self.free_pages(thread.block);
        self.free_pages(thread.stack);
        // A mutex that it still has is free now
        for handle in self.threads.handles.iter_mut().flatten() {
            if let Object::Mutex { owner, count } = &mut handle.object {
                if *owner == thread.id {
                    (*owner, *count) = (0, 0);
                }
            }
        }
        if let Some(Object::Thread { ended, .. }) = self.threads.object(thread.handle) {
            *ended = Some(code);
        }
        self.threads.close(thread.handle);
        self.threads.current = 0;
        self.threads.ended = true;
        self.threads.switch = true;
        Reply::Resume
    }

    /// The thread that runs has to wait
    pub(super) fn wait(&mut self, wait: Wait, esp: u32, arguments: u8) {
        self.threads.turns += 1;
        let thread = &mut self.threads.list[self.threads.current];
        thread.turn = self.threads.turns;
        thread.state = State::Waiting(wait, esp, arguments);
        self.threads.switch = true;
    }

    /// Decides which thread runs next, and for how long
    pub(super) fn schedule(&mut self) {
        loop {
            self.threads.switch = false;
            self.count_time();
            let now = self.threads.time;
            self.keep_pace(now);
            self.pass_timers(now);
            self.wake(now);
            let Some((next, turn, cost)) = self.next_thread() else {
                // Nobody can go on yet
                match self.deadline() {
                    FOREVER => {
                        let text = "all of the program's threads wait for something that won't happen".into();
                        self.event = Some(Event::Stopped(text));
                        return
                    },
                    at => self.set_time(at.max(now + 1)),
                }
                continue
            };
            self.switch_to(next);
            if self.event.is_some() {
                return
            }
            // (What it did right after a wait may have changed everything)
            if !self.threads.switch {
                let until = self.deadline().min(now.saturating_add(turn));
                self.threads.cost = cost;
                self.cpu.limit = self.cpu.count + until.saturating_sub(now).div_ceil(cost).max(1);
                return
            }
        }
    }

    /// Lets the front end wait if the PC's clock is ahead of the real one. It's enough to look now and then.
    fn keep_pace(&mut self, now: u64) {
        if now >= self.threads.waited + 4 * MILLISECOND {
            self.host.wait(now);
            self.threads.waited = now;
        }
    }

    /// When the next thing happens that threads can wait for
    fn deadline(&self) -> u64 {
        let waits = self.threads.list.iter().filter(|thread| thread.suspended == 0).map(|thread| match &thread.state {
            State::Waiting(Wait { what: What::Message(_), until, .. }, ..) => {
                (*until).min(self.threads.time + MILLISECOND)
            },
            State::Waiting(wait, ..) => wait.until,
            _ => FOREVER,
        });
        let timers = self.threads.handles.iter().flatten().map(|handle| match &handle.object {
            Object::Timer { due, .. } => *due,
            _ => FOREVER,
        });
        waits.chain(timers).min().unwrap_or(FOREVER).min(self.next_sound_event())
    }

    fn pass_timers(&mut self, now: u64) {
        for handle in self.threads.handles.iter_mut().flatten() {
            if let Object::Timer { set, due, period, .. } = &mut handle.object {
                if *due <= now {
                    *set = true;
                    *due = if *period > 0 { (*due + *period).max(now + 1) } else { FOREVER };
                }
            }
        }
        self.pass_sound(now);
    }

    /// Lets threads go on that have got what they waited for
    fn wake(&mut self, now: u64) {
        let waiting = |thread: &Thread| matches!(thread.state, State::Waiting(..));
        if !self.threads.list.iter().any(waiting) {
            return
        }
        // First come, first served
        let mut order: Vec<usize> = (0..self.threads.list.len()).filter(|&n| waiting(&self.threads.list[n])).collect();
        order.sort_by_key(|&n| self.threads.list[n].turn);
        for n in order {
            let thread = &mut self.threads.list[n];
            let State::Waiting(wait, esp, arguments) = std::mem::replace(&mut thread.state, State::Ready) else {
                continue
            };
            let id = thread.id;
            let result = self.wait_result(&wait.what, id).or((now >= wait.until).then_some(TIMEOUT));
            self.threads.list[n].state = match result {
                Some(result) => State::Woken(wait.then, result, esp, arguments),
                None => State::Waiting(wait, esp, arguments),
            };
        }
    }

    /// Takes what a thread waits for, if it can have it now
    fn wait_result(&mut self, what: &What, id: u32) -> Option<u32> {
        match what {
            What::Time => None,
            What::Section(section) => self.enter_section(*section, id).then_some(0),
            What::Handles(handles, false) => self.take_one(handles, id),
            What::Handles(handles, true) => {
                let all = handles.iter().all(|&handle| self.threads.is_free(handle, id));
                all.then(|| {
                    handles.iter().for_each(|&handle| self.threads.take(handle, id));
                    0
                })
            },
            What::Message(handles) => {
                let found = self.take_one(handles, id);
                found.or_else(|| self.has_message().then_some(handles.len() as u32))
            },
        }
    }

    fn take_one(&mut self, handles: &[u32], id: u32) -> Option<u32> {
        let n = handles.iter().position(|&handle| self.threads.is_free(handle, id))?;
        self.threads.take(handles[n], id);
        Some(n as u32)
    }

    /// Which thread is to run, for how long at most, and what each instruction costs it
    fn next_thread(&self) -> Option<(usize, u64, u64)> {
        let threads = &self.threads;
        let ready = |n: &usize| {
            let thread = &threads.list[*n];
            thread.suspended == 0 && !matches!(thread.state, State::Waiting(..))
        };
        let oldest = |choice: &dyn Fn(&usize) -> bool| {
            (0..threads.list.len()).filter(ready).filter(|n| choice(n)).min_by_key(|&n| threads.list[n].turn)
        };
        let critical = |n: &usize| threads.list[*n].priority >= TIME_CRITICAL;
        if let Some(n) = oldest(&critical) {
            return Some((n, FOREVER, INSTRUCTION))
        }
        // One that has what the main thread or a critical one waits for
        let mut wanted = None;
        for n in (0..threads.list.len()).filter(|n| *n == 0 || critical(n)) {
            if let State::Waiting(Wait { what: What::Section(section), .. }, ..) = threads.list[n].state {
                wanted = Some(self.cpu.memory.u32(section + SECTION_OWNER));
            }
        }
        if let Some(n) = oldest(&|n| Some(threads.list[*n].id) == wanted) {
            return Some((n, FOREVER, INSTRUCTION))
        }
        let other = oldest(&|n| *n != 0);
        let main = ready(&0);
        match other {
            Some(n) if !main || threads.main_time >= MAIN_TURN => {
                let busy = match &threads.list[0].state {
                    State::Waiting(wait, ..) => matches!(wait.what, What::Time),
                    _ => true,
                };
                let loading = threads.time >= threads.last_picture + LOADING;
                let cost = if busy && !loading { BACKGROUND_INSTRUCTION } else { INSTRUCTION };
                Some((n, OTHER_TURN, cost))
            },
            Some(_) => Some((0, MAIN_TURN - threads.main_time, INSTRUCTION)),
            None => main.then_some((0, FOREVER, INSTRUCTION)),
        }
    }

    /// Lets a thread have the processor
    fn switch_to(&mut self, next: usize) {
        let threads = &mut self.threads;
        if threads.ended || next != threads.current {
            if !threads.ended {
                std::mem::swap(&mut self.cpu.now, &mut threads.list[threads.current].context);
            }
            std::mem::swap(&mut self.cpu.now, &mut threads.list[next].context);
            threads.current = next;
            threads.ended = false;
        }
        if next != 0 {
            threads.main_time = 0;
        }
        threads.turns += 1;
        let thread = &mut threads.list[next];
        thread.turn = threads.turns;
        if let State::Woken(then, result, esp, arguments) = std::mem::replace(&mut thread.state, State::Ready) {
            let reply = then(self, result);
            self.answer(reply, esp, arguments);
        }
    }

    /// The thread looks at the clock, or whether there's a message (which counts for more), and then does `then`.
    ///
    /// If the main thread does that all the time, it waits for the next frame. So that it doesn't have to look so
    /// often, it then waits a little each time: for a quarter of the time that's left until the frame should start
    /// going by the last ones. So it still gets it right to a few microseconds.
    pub(super) fn look(&mut self, weight: u32, then: impl FnOnce(&mut Pc) -> Reply + 'static) -> Reply {
        const CLOSE: u64 = 3000;
        const ENOUGH: u32 = 48;
        let looking = &mut self.threads.looking;
        let close = self.cpu.count - looking.last < CLOSE;
        looking.last = self.cpu.count;
        looking.times = if close { looking.times.saturating_add(weight) } else { weight };
        if self.threads.current != 0 || looking.times < ENOUGH {
            self.take_time(500);
            return then(self)
        }
        let times = looking.times;
        let [before, last] = looking.ends;
        let length = last.saturating_sub(before);
        let now = self.now();
        let left = (last + length).saturating_sub(now);
        let step = if (2 * MILLISECOND..200 * MILLISECOND).contains(&length) && left > 0 {
            (left / 4).clamp(2 * MICROSECOND, MILLISECOND)
        } else {
            // It takes longer than the last time. There's no telling how much, so the steps get longer, too.
            let late = now.saturating_sub(last + length);
            (late / 16).clamp(2 * MICROSECOND, 200 * MICROSECOND).min(u64::from(times) * MICROSECOND)
        };
        let then: Then = Box::new(move |pc, _| {
            pc.threads.looking.last = pc.cpu.count;
            pc.threads.looking.end = Some(pc.now());
            then(pc)
        });
        Reply::Wait(Wait { what: What::Time, until: now + step, then })
    }

    /// The program showed a picture
    pub(super) fn picture_shown(&mut self) {
        let now = self.now();
        self.threads.last_picture = now;
        let looking = &mut self.threads.looking;
        looking.times = 0;
        if let Some(end) = looking.end.take() {
            looking.ends = [looking.ends[1], end];
        }
    }

    /// Gets what the player did since the last time, unless that was just now
    pub(super) fn poll(&mut self) {
        let now = self.now();
        if now < self.threads.polled + MILLISECOND {
            return
        }
        let poll = self.host.poll(now);
        self.threads.polled = now + poll.behind;
        if poll.behind > 0 {
            self.take_time(poll.behind);
            self.threads.waited = self.threads.polled;
            // The frames that this makes longer say nothing about how long others will be
            self.threads.looking.ends = self.threads.looking.ends.map(|end| end + poll.behind);
        }
        for input in poll.inputs {
            self.input(input);
        }
    }

    pub(super) fn last_error(&self) -> u32 {
        self.cpu.memory.u32(self.cpu.now.regs[FS] + block::LAST_ERROR)
    }

    pub(super) fn set_last_error(&mut self, error: u32) {
        self.cpu.memory.set(self.cpu.now.regs[FS] + block::LAST_ERROR, error);
    }

    /// Returns `value` after an error
    pub(super) fn fail(&mut self, error: u32, value: u32) -> u32 {
        self.set_last_error(error);
        value
    }

    /// When a wait of so many milliseconds ends
    pub(super) fn time_in(&self, milliseconds: u32) -> u64 {
        match milliseconds {
            u32::MAX => FOREVER,
            _ => self.now() + u64::from(milliseconds) * MILLISECOND,
        }
    }

    fn sleep(&mut self, milliseconds: u32) -> Reply {
        // Even with zero, other threads get a turn
        let until = self.time_in(milliseconds).max(self.now() + 10 * MICROSECOND);
        Reply::Wait(Wait { what: What::Time, until, then: Box::new(|_, _| Reply::Value(0)) })
    }

    fn wait_for(&mut self, handles: Vec<u32>, all: bool, milliseconds: u32) -> Reply {
        if handles.iter().any(|&handle| self.threads.handle(handle).is_none() && handle < u32::MAX - 1) {
            return self.fail(error::INVALID_HANDLE, FAILED).into()
        }
        let (what, id) = (What::Handles(handles, all), self.threads.current_id());
        match self.wait_result(&what, id) {
            Some(result) => result.into(),
            None if milliseconds == 0 => TIMEOUT.into(),
            None => {
                let until = self.time_in(milliseconds);
                Reply::Wait(Wait { what, until, then: Box::new(|_, result| result.into()) })
            },
        }
    }

    fn handle_list(&self, count: u32, handles: u32) -> Vec<u32> {
        (0..count.min(64)).map(|n| self.cpu.memory.u32(handles + 4 * n)).collect()
    }

    /// Waits for a message or one of the handles
    pub(super) fn wait_for_message(&mut self, count: u32, handles: u32, milliseconds: u32) -> Reply {
        let (what, id) = (What::Message(self.handle_list(count, handles)), self.threads.current_id());
        self.poll();
        match self.wait_result(&what, id) {
            Some(result) => result.into(),
            None if milliseconds == 0 => TIMEOUT.into(),
            None => {
                let until = self.time_in(milliseconds);
                Reply::Wait(Wait { what, until, then: Box::new(|_, result| result.into()) })
            },
        }
    }

    /// Makes something with a handle, or finds the one that has this name already
    fn create_object(&mut self, name: Option<String>, object: Object) -> u32 {
        self.set_last_error(0);
        let Some(name) = name else { return self.threads.add_object(object) };
        if let Some(&handle) = self.threads.names.get(&name) {
            if let Some(Some(known)) = self.threads.handles.get_mut(((handle - FIRST_HANDLE) / 4) as usize) {
                known.uses += 1;
            }
            return self.fail(error::ALREADY_EXISTS, handle)
        }
        let handle = self.threads.add_object(object);
        self.threads.names.insert(name, handle);
        handle
    }

    fn object_name(&self, name: u32, wide: bool) -> Option<String> {
        (name != 0).then(|| if wide { self.wide_text(name) } else { self.ansi_text(name) })
    }

    fn set_event(&mut self, handle: u32, value: bool) -> Reply {
        match self.threads.object(handle) {
            Some(Object::Event { set, .. }) => {
                *set = value;
                self.threads.switch |= value;
                true.into()
            },
            _ => self.fail(error::INVALID_HANDLE, 0).into(),
        }
    }

    /// For other parts that tell the program about something with an event
    pub(super) fn signal(&mut self, handle: u32) {
        if let Some(Object::Event { set, .. }) = self.threads.object(handle) {
            *set = true;
        }
    }

    fn create_timer(&mut self, manual: u32, name: Option<String>) -> u32 {
        self.create_object(name, Object::Timer { manual: manual != 0, set: false, due: FOREVER, period: 0 })
    }

    fn enter_section(&mut self, section: u32, id: u32) -> bool {
        let memory = &mut self.cpu.memory;
        let owner = memory.u32(section + SECTION_OWNER);
        if owner != 0 && owner != id {
            return false
        }
        let count = memory.u32(section + SECTION_COUNT) + 1;
        memory.set(section + SECTION_COUNT, count);
        memory.set(section + SECTION_LOCKS, count - 1);
        memory.set(section + SECTION_OWNER, id);
        true
    }

    fn initialize_section(&mut self, section: u32) {
        let zeros = [SECTION_COUNT, SECTION_OWNER, 16, 20].map(|at| (at, 0));
        for (at, value) in [(0, u32::MAX), (SECTION_LOCKS, u32::MAX)].into_iter().chain(zeros) {
            self.cpu.memory.set(section + at, value);
        }
    }

    /// The thread that a handle is for, by its place in the list
    fn thread(&mut self, handle: u32) -> Option<usize> {
        let id = match self.threads.object(handle) {
            _ if handle == u32::MAX - 1 => self.threads.current_id(),
            Some(Object::Thread { id, .. }) => *id,
            _ => return None,
        };
        self.threads.list.iter().position(|thread| thread.id == id)
    }

    fn value_place(&self, start: u32, n: u32, most: usize) -> Option<u32> {
        ((n as usize) < most).then(|| self.cpu.now.regs[FS] + start + 4 * n)
    }

    /// Gives out a number for a value that each thread has its own of
    fn new_value(&mut self) -> u32 {
        let values = &mut self.threads.values;
        let place = values.iter().position(|used| !used).unwrap_or(values.len());
        if place >= VALUES {
            return u32::MAX
        }
        if place == values.len() {
            values.push(true);
        }
        values[place] = true;
        self.clear_value(block::VALUES, place as u32);
        place as u32
    }

    fn clear_value(&mut self, start: u32, n: u32) {
        for thread in &self.threads.list {
            self.cpu.memory.set(thread.block + start + 4 * n, 0u32);
        }
    }
}

/// Where things are in a critical section
const SECTION_LOCKS: u32 = 4;
const SECTION_COUNT: u32 = 8;
const SECTION_OWNER: u32 = 12;

const CREATE_SUSPENDED: u32 = 4;

functions! { FUNCTIONS, stdcall, pc:
    GetCurrentThread() { u32::MAX - 1 }
    GetCurrentThreadId() { pc.threads.current_id() }
    CreateThread(_security, stack, start, parameter, flags, id) {
        let stack = if stack == 0 { pc.modules[0].stack } else { stack };
        let mut thread = pc.new_thread(start, parameter, stack.max(0x4_0000));
        thread.suspended = u32::from(flags & CREATE_SUSPENDED != 0);
        thread.handle = pc.threads.add_object(Object::Thread { id: thread.id, ended: None });
        if let Some(Some(handle)) = pc.threads.handles.get_mut(((thread.handle - FIRST_HANDLE) / 4) as usize) {
            // One for the program and one for the thread itself
            handle.uses = 2;
        }
        if id != 0 {
            pc.cpu.memory.set(id, thread.id);
        }
        let handle = thread.handle;
        pc.note(format_args!("thread {} starts at {:x}", thread.id, start));
        pc.threads.list.push(thread);
        pc.threads.switch = true;
        handle
    }
    ExitThread(code) { pc.end_thread(code) }
    ResumeThread(handle) {
        match pc.thread(handle) {
            Some(n) => {
                let suspended = &mut pc.threads.list[n].suspended;
                let before = *suspended;
                *suspended = before.saturating_sub(1);
                pc.threads.switch = true;
                before
            },
            None => u32::MAX,
        }
    }
    SuspendThread(handle) {
        match pc.thread(handle) {
            Some(n) => {
                pc.threads.list[n].suspended += 1;
                pc.threads.switch = true;
                pc.threads.list[n].suspended - 1
            },
            None => u32::MAX,
        }
    }
    GetExitCodeThread(handle, code) {
        const STILL_ACTIVE: u32 = 259;
        match pc.threads.object(handle) {
            Some(Object::Thread { ended, .. }) => {
                let value = ended.unwrap_or(STILL_ACTIVE);
                pc.cpu.memory.set(code, value);
                true
            },
            _ => false,
        }
    }
    GetThreadId(handle) { pc.thread(handle).map_or(0, |n| pc.threads.list[n].id) }
    SetThreadPriority(handle, priority) {
        let place = pc.thread(handle);
        if let Some(n) = place {
            let id = pc.threads.list[n].id;
            pc.note(format_args!("thread {} has priority {}", id, priority as i32));
            pc.threads.list[n].priority = priority as i32;
            pc.threads.switch = true;
        }
        place.is_some()
    }
    GetThreadPriority(handle) { pc.thread(handle).map_or(0x7fff_ffff, |n| pc.threads.list[n].priority as u32) }
    SetThreadPriorityBoost(_thread, _disable) { true }
    SetThreadAffinityMask(_thread, _mask) { 1 }
    SetThreadIdealProcessor(_thread, _processor) { 0 }
    SetThreadStackGuarantee(size) {
        pc.cpu.memory.set(size, 0u32);
        true
    }
    SwitchToThread() { pc.sleep(0) }
    Sleep(milliseconds) { pc.sleep(milliseconds) }
    SleepEx(milliseconds, _alertable) { pc.sleep(milliseconds) }

    QueryPerformanceCounter(counter) {
        pc.look(1, move |pc| {
            let time = pc.time_since_boot() / 100;
            pc.cpu.memory.set(counter, time);
            true.into()
        })
    }
    QueryPerformanceFrequency(frequency) {
        pc.cpu.memory.set(frequency, 10_000_000u64);
        true
    }
    GetTickCount() { pc.look(1, |pc| ((pc.time_since_boot() / 15_625_000 * 15_625 / 1000) as u32).into()) }
    GetTickCount64() { pc.look(1, |pc| Reply::Long(pc.time_since_boot() / 15_625_000 * 15_625 / 1000)) }

    CloseHandle(handle) {
        let closed = pc.threads.close(handle);
        if closed { true.into() } else { Reply::Value(pc.fail(error::INVALID_HANDLE, 0)) }
    }
    DuplicateHandle(_from, handle, _to, out, _access, _inherit, _options) {
        // The same one again, which then has to be closed once more
        let place = (handle.wrapping_sub(FIRST_HANDLE) / 4) as usize;
        if let Some(Some(known)) = pc.threads.handles.get_mut(place) {
            known.uses += 1;
        }
        pc.cpu.memory.set(out, handle);
        true
    }
    WaitForSingleObject(handle, milliseconds) { pc.wait_for(vec![handle], false, milliseconds) }
    WaitForSingleObjectEx(handle, milliseconds, _alertable) { pc.wait_for(vec![handle], false, milliseconds) }
    WaitForMultipleObjects(count, handles, all, milliseconds) {
        let handles = pc.handle_list(count, handles);
        pc.wait_for(handles, all != 0, milliseconds)
    }
    WaitForMultipleObjectsEx(count, handles, all, milliseconds, _alertable) {
        let handles = pc.handle_list(count, handles);
        pc.wait_for(handles, all != 0, milliseconds)
    }
    CreateEventA(_security, manual, set, name) {
        let name = pc.object_name(name, false);
        pc.create_object(name, Object::Event { manual: manual != 0, set: set != 0 })
    }
    CreateEventW(_security, manual, set, name) {
        let name = pc.object_name(name, true);
        pc.create_object(name, Object::Event { manual: manual != 0, set: set != 0 })
    }
    SetEvent(handle) { pc.set_event(handle, true) }
    ResetEvent(handle) { pc.set_event(handle, false) }
    CreateMutexA(_security, own, name) {
        let (name, owner) = (pc.object_name(name, false), if own != 0 { pc.threads.current_id() } else { 0 });
        pc.create_object(name, Object::Mutex { owner, count: u32::from(own != 0) })
    }
    CreateMutexW(_security, own, name) {
        let (name, owner) = (pc.object_name(name, true), if own != 0 { pc.threads.current_id() } else { 0 });
        pc.create_object(name, Object::Mutex { owner, count: u32::from(own != 0) })
    }
    ReleaseMutex(handle) {
        let id = pc.threads.current_id();
        match pc.threads.object(handle) {
            Some(Object::Mutex { owner, count }) if *owner == id => {
                *count -= 1;
                if *count == 0 {
                    *owner = 0;
                    pc.threads.switch = true;
                }
                true
            },
            _ => false,
        }
    }
    CreateSemaphoreA(_security, count, most, name) {
        let name = pc.object_name(name, false);
        pc.create_object(name, Object::Semaphore { count, most })
    }
    CreateSemaphoreW(_security, count, most, name) {
        let name = pc.object_name(name, true);
        pc.create_object(name, Object::Semaphore { count, most })
    }
    CreateSemaphoreExW(_security, count, most, name, _flags, _access) {
        let name = pc.object_name(name, true);
        pc.create_object(name, Object::Semaphore { count, most })
    }
    ReleaseSemaphore(handle, more, before) {
        let old = match pc.threads.object(handle) {
            Some(Object::Semaphore { count, most }) if count.saturating_add(more) <= *most => {
                *count += more;
                Some(*count - more)
            },
            _ => None,
        };
        if let (Some(old), 1..) = (old, before) {
            pc.cpu.memory.set(before, old);
        }
        pc.threads.switch = true;
        old.is_some()
    }
    CreateWaitableTimerA(_security, manual, name) {
        let name = pc.object_name(name, false);
        pc.create_timer(manual, name)
    }
    CreateWaitableTimerW(_security, manual, name) {
        let name = pc.object_name(name, true);
        pc.create_timer(manual, name)
    }
    SetWaitableTimer(handle, time, repeat, _function, _argument, _resume) {
        let (now, time) = (pc.now(), pc.cpu.memory.u64(time) as i64);
        // Negative ones are how long from now, in steps of 100 ns
        let at = if time <= 0 {
            now + time.unsigned_abs() * 100
        } else {
            (time as u64 * 100).saturating_sub(pc.file_time() * 100).saturating_add(now)
        };
        match pc.threads.object(handle) {
            Some(Object::Timer { set, due, period, .. }) => {
                (*set, *due, *period) = (false, at, u64::from(repeat) * MILLISECOND);
                pc.threads.switch = true;
                true
            },
            _ => false,
        }
    }
    CancelWaitableTimer(handle) {
        match pc.threads.object(handle) {
            Some(Object::Timer { due, .. }) => {
                *due = FOREVER;
                true
            },
            _ => false,
        }
    }

    InitializeCriticalSection(section) { pc.initialize_section(section) }
    InitializeCriticalSectionAndSpinCount(section, _spins) {
        pc.initialize_section(section);
        true
    }
    InitializeCriticalSectionEx(section, _spins, _flags) {
        pc.initialize_section(section);
        true
    }
    SetCriticalSectionSpinCount(_section, _spins) { 0 }
    DeleteCriticalSection(section) { pc.cpu.memory.fill(section, 24, 0) }
    EnterCriticalSection(section) {
        let id = pc.threads.current_id();
        if pc.enter_section(section, id) {
            Reply::Value(0)
        } else {
            let (what, until) = (What::Section(section), FOREVER);
            Reply::Wait(Wait { what, until, then: Box::new(|_, _| Reply::Value(0)) })
        }
    }
    TryEnterCriticalSection(section) {
        let id = pc.threads.current_id();
        pc.enter_section(section, id)
    }
    LeaveCriticalSection(section) {
        let memory = &mut pc.cpu.memory;
        let count = memory.u32(section + SECTION_COUNT).wrapping_sub(1);
        // (One that nobody is in is left alone)
        if count != u32::MAX {
            memory.set(section + SECTION_COUNT, count);
            memory.set(section + SECTION_LOCKS, count.wrapping_sub(1));
            if count == 0 {
                memory.set(section + SECTION_OWNER, 0u32);
                let waits = |thread: &Thread| match thread.state {
                    State::Waiting(Wait { what: What::Section(wanted), .. }, ..) => wanted == section,
                    _ => false,
                };
                if pc.threads.list.iter().any(waits) {
                    pc.threads.switch = true;
                }
            }
        }
    }

    TlsAlloc() { pc.new_value() }
    TlsFree(n) {
        let known = pc.threads.values.get_mut(n as usize).map(|used| std::mem::take(used));
        known.unwrap_or(false)
    }
    TlsGetValue(n) {
        pc.set_last_error(0);
        pc.value_place(block::VALUES, n, VALUES).map_or(0, |at| pc.cpu.memory.u32(at))
    }
    TlsSetValue(n, value) {
        let place = pc.value_place(block::VALUES, n, VALUES);
        if let Some(at) = place {
            pc.cpu.memory.set(at, value);
        }
        place.is_some()
    }
    FlsAlloc(destroy) {
        let values = &mut pc.threads.fiber_values;
        if values.is_empty() {
            // Windows never gives out the first one
            values.push(Some(0));
        }
        let place = values.iter().position(|used| used.is_none()).unwrap_or(values.len());
        if place >= FIBER_VALUES {
            u32::MAX
        } else {
            if place == values.len() {
                values.push(None);
            }
            values[place] = Some(destroy);
            pc.clear_value(block::FIBER_VALUES, place as u32);
            place as u32
        }
    }
    FlsFree(n) {
        let known = pc.threads.fiber_values.get_mut(n as usize).map(|used| std::mem::take(used));
        known.is_some()
    }
    FlsGetValue(n) {
        pc.set_last_error(0);
        pc.value_place(block::FIBER_VALUES, n, FIBER_VALUES).map_or(0, |at| pc.cpu.memory.u32(at))
    }
    FlsSetValue(n, value) {
        let place = pc.value_place(block::FIBER_VALUES, n, FIBER_VALUES);
        if let Some(at) = place {
            pc.cpu.memory.set(at, value);
        }
        place.is_some()
    }
}

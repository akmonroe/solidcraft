//! More thread-local keys than bionic has. Rust's standard library has no native thread-locals on
//! Android: each `thread_local!` is a pthread key, made the first time it is used, and bionic
//! gives a process 128 keys, shared with the libraries Android loads beside the app (its runtime,
//! the graphics driver). SolidCraft uses more than that, so the first use of one past the limit
//! ended the app ("fatal runtime error: out of TLS keys", #17942). The library's own calls to the
//! four key functions come here instead (`-Wl,--wrap`, see build.rs): its keys live in a table per
//! thread, held in a single key of the C library's, and behave as POSIX says: a value per thread,
//! destructors when a thread ends (in passes, while they leave values behind), and a deleted key's
//! slot reused with the old key's values gone.
//!
//! Built on Linux as well, where it calls the C library's own functions, so that its tests run on
//! the host; only the Android library routes anything here. Every function is `unsafe` FFI with
//! the contract of the pthread function it stands for: there is no safe API to build this on.

#![allow(unsafe_code)]

use std::ffi::{c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

type Key = libc::pthread_key_t;
type Destructor = unsafe extern "C" fn(*mut c_void);

#[cfg(target_os = "android")]
unsafe extern "C" {
    #[link_name = "__real_pthread_key_create"]
    fn real_key_create(key: *mut Key, destructor: Option<Destructor>) -> c_int;
    #[link_name = "__real_pthread_key_delete"]
    fn real_key_delete(key: Key) -> c_int;
    #[link_name = "__real_pthread_getspecific"]
    fn real_getspecific(key: Key) -> *mut c_void;
    #[link_name = "__real_pthread_setspecific"]
    fn real_setspecific(key: Key, value: *const c_void) -> c_int;
}

#[cfg(not(target_os = "android"))]
use libc::{
    pthread_getspecific as real_getspecific, pthread_key_create as real_key_create, pthread_key_delete as real_key_delete,
    pthread_setspecific as real_setspecific,
};

/// Keys in a chunk of a thread's table, and chunks: the table grows a chunk at a time.
const CHUNK: usize = 128;
const CHUNKS: usize = 32;
/// The keys there can be at once.
pub const MAX_KEYS: usize = CHUNK * CHUNKS;
/// Passes over a thread's values when it ends (bionic's and glibc's `PTHREAD_DESTRUCTOR_ITERATIONS`).
const PASSES: usize = 4;

/// The keys handed out here: bit 30 set, bit 31 clear, the slot below. Neither C library makes
/// such a key (bionic's have bit 31 set, glibc's are small numbers), and none is 0, which the
/// standard library takes for "no key yet".
const OURS: u32 = 1 << 30;
const MARK: u32 = 3 << 30;

const FREE: u8 = 0;
const USED: u8 = 1;

static STATE: [AtomicU8; MAX_KEYS] = [const { AtomicU8::new(FREE) }; MAX_KEYS];
/// Raised when a key is deleted: the values its slot holds in every thread are then the old key's.
static GENERATION: [AtomicU32; MAX_KEYS] = [const { AtomicU32::new(0) }; MAX_KEYS];
/// Each key's destructor as an address (0: none).
static DESTRUCTOR: [AtomicUsize; MAX_KEYS] = [const { AtomicUsize::new(0) }; MAX_KEYS];
/// The C library's key holding each thread's table, plus one (0: not made yet).
static TABLES: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
#[repr(C)]
struct Slot {
    value: *mut c_void,
    generation: u32,
}

/// A thread's values: chunks of `CHUNK` slots, made (zeroed) when a key in them is first set.
#[repr(C)]
struct Table {
    chunks: [*mut Slot; CHUNKS],
}

fn encode(slot: usize) -> Key {
    Key::from_ne_bytes((OURS | slot as u32).to_ne_bytes())
}

/// A key's bits: bionic's keys are `int`, glibc's `unsigned int`.
fn bits(key: Key) -> u32 {
    u32::from_ne_bytes(key.to_ne_bytes())
}

fn decode(key: Key) -> Option<usize> {
    let bits = bits(key);
    let slot = (bits & !MARK) as usize;
    (bits & MARK == OURS && slot < MAX_KEYS).then_some(slot)
}

fn tables_key() -> Option<Key> {
    match TABLES.load(Ordering::Acquire) {
        0 => None,
        stored => Some(stored.wrapping_sub(1) as Key),
    }
}

/// The key of the threads' tables, made the first time a key is.
fn make_tables_key() -> Option<Key> {
    if let Some(key) = tables_key() {
        return Some(key);
    }
    let mut made: Key = 0;
    // SAFETY: `made` is a key to write; `thread_exit` is the destructor this key needs.
    if unsafe { real_key_create(&mut made, Some(thread_exit)) } != 0 {
        return None;
    }
    let stored = (made as u64).wrapping_add(1);
    match TABLES.compare_exchange(0, stored, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Some(made),
        Err(theirs) => {
            // SAFETY: the key just made, which nothing else has seen.
            unsafe { real_key_delete(made) };
            Some(theirs.wrapping_sub(1) as Key)
        }
    }
}

/// This thread's table; made when `make` and there is none.
///
/// # Safety
/// The table is the calling thread's alone: the pointer must not be passed to another thread.
unsafe fn table(make: bool) -> Option<*mut Table> {
    let tables = tables_key()?;
    // SAFETY: `tables` was made by `make_tables_key`.
    let found = unsafe { real_getspecific(tables) }.cast::<Table>();
    if !found.is_null() || !make {
        return (!found.is_null()).then_some(found);
    }
    // SAFETY: calloc's result is checked; zeroed memory is a table without chunks.
    let made = unsafe { libc::calloc(1, size_of::<Table>()) }.cast::<Table>();
    if made.is_null() {
        return None;
    }
    // SAFETY: as above; the table is freed again if the C library cannot hold it.
    if unsafe { real_setspecific(tables, made.cast()) } != 0 {
        unsafe { libc::free(made.cast()) };
        return None;
    }
    Some(made)
}

/// Runs the destructors of a thread's values when it ends, then frees its table.
unsafe extern "C" fn thread_exit(table: *mut c_void) {
    let table = table.cast::<Table>();
    let Some(tables) = tables_key() else { return };
    if table.is_null() {
        return;
    }
    // The C library cleared the key before calling here: set it again, so the destructors below
    // find the other keys' values, and may set them.
    // SAFETY: `table` is this thread's, from this key.
    unsafe { real_setspecific(tables, table.cast()) };
    for _ in 0..PASSES {
        let mut ran = false;
        for chunk_at in 0..CHUNKS {
            // SAFETY: the table and its chunks are this thread's; a destructor may add a chunk,
            // so the chunk is read again for each pass, and no reference is held across a call.
            let chunk = unsafe { (*table).chunks[chunk_at] };
            if chunk.is_null() {
                continue;
            }
            for at in 0..CHUNK {
                let slot = chunk_at * CHUNK + at;
                // SAFETY: `at` < CHUNK, the chunk's length.
                let place = unsafe { chunk.add(at) };
                let Slot { value, generation } = unsafe { place.read() };
                if value.is_null() || generation != GENERATION[slot].load(Ordering::Acquire) {
                    continue;
                }
                unsafe { place.write(Slot { value: ptr::null_mut(), generation }) };
                let destructor = DESTRUCTOR[slot].load(Ordering::Acquire);
                if destructor != 0 {
                    // SAFETY: stored from a `Destructor` by `key_create`.
                    let destructor = unsafe { std::mem::transmute::<usize, Destructor>(destructor) };
                    unsafe { destructor(value) };
                    ran = true;
                }
            }
        }
        if !ran {
            break;
        }
    }
    // SAFETY: as above; nothing reads the table after this.
    unsafe {
        real_setspecific(tables, ptr::null());
        for chunk_at in 0..CHUNKS {
            let chunk = (*table).chunks[chunk_at];
            if !chunk.is_null() {
                libc::free(chunk.cast());
            }
        }
        libc::free(table.cast());
    }
}

/// `pthread_key_create`.
///
/// # Safety
/// `key` points to a key to write.
pub unsafe fn key_create(key: *mut Key, destructor: Option<Destructor>) -> c_int {
    if key.is_null() {
        return libc::EINVAL;
    }
    if make_tables_key().is_none() {
        return libc::EAGAIN;
    }
    for (slot, state) in STATE.iter().enumerate() {
        if state.compare_exchange(FREE, USED, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            DESTRUCTOR[slot].store(destructor.map_or(0, |d| d as usize), Ordering::Release);
            // SAFETY: the caller's key to write.
            unsafe { key.write(encode(slot)) };
            return 0;
        }
    }
    libc::EAGAIN
}

/// `pthread_key_delete`: the key's values in every thread are gone, without their destructors.
///
/// # Safety
/// As `pthread_key_delete`: `key` is not used again.
pub unsafe fn key_delete(key: Key) -> c_int {
    let Some(slot) = decode(key) else {
        // SAFETY: a key of the C library's, passed on.
        return unsafe { real_key_delete(key) };
    };
    if STATE[slot].load(Ordering::Acquire) != USED {
        return libc::EINVAL;
    }
    DESTRUCTOR[slot].store(0, Ordering::Release);
    GENERATION[slot].fetch_add(1, Ordering::AcqRel);
    STATE[slot].store(FREE, Ordering::Release);
    0
}

/// `pthread_getspecific`.
///
/// # Safety
/// As `pthread_getspecific`: `key` was made and not deleted.
pub unsafe fn getspecific(key: Key) -> *mut c_void {
    let Some(slot) = decode(key) else {
        // SAFETY: a key of the C library's, passed on.
        return unsafe { real_getspecific(key) };
    };
    // SAFETY: this thread's table, used here only.
    let Some(table) = (unsafe { table(false) }) else { return ptr::null_mut() };
    let chunk = unsafe { (*table).chunks[slot / CHUNK] };
    if chunk.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: the slot is inside the chunk.
    let Slot { value, generation } = unsafe { chunk.add(slot % CHUNK).read() };
    if generation == GENERATION[slot].load(Ordering::Acquire) { value } else { ptr::null_mut() }
}

/// `pthread_setspecific`.
///
/// # Safety
/// As `pthread_setspecific`: `key` was made and not deleted.
pub unsafe fn setspecific(key: Key, value: *const c_void) -> c_int {
    let Some(slot) = decode(key) else {
        // SAFETY: a key of the C library's, passed on.
        return unsafe { real_setspecific(key, value) };
    };
    if STATE[slot].load(Ordering::Acquire) != USED {
        return libc::EINVAL;
    }
    // SAFETY: this thread's table, used here only.
    let Some(table) = (unsafe { table(!value.is_null()) }) else {
        return if value.is_null() { 0 } else { libc::ENOMEM };
    };
    let chunk_place = unsafe { ptr::addr_of_mut!((*table).chunks[slot / CHUNK]) };
    let mut chunk = unsafe { chunk_place.read() };
    if chunk.is_null() {
        if value.is_null() {
            return 0;
        }
        // SAFETY: calloc's result is checked; zeroed slots hold nothing.
        chunk = unsafe { libc::calloc(CHUNK, size_of::<Slot>()) }.cast::<Slot>();
        if chunk.is_null() {
            return libc::ENOMEM;
        }
        unsafe { chunk_place.write(chunk) };
    }
    let generation = GENERATION[slot].load(Ordering::Acquire);
    // SAFETY: the slot is inside the chunk.
    unsafe { chunk.add(slot % CHUNK).write(Slot { value: value.cast_mut(), generation }) };
    0
}

/// The keys made here and not deleted.
pub fn in_use() -> usize {
    STATE.iter().filter(|s| s.load(Ordering::Relaxed) == USED).count()
}

/// What the library calls instead of the C library's functions (build.rs's `--wrap`).
#[cfg(target_os = "android")]
mod wrapped {
    use super::*;

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __wrap_pthread_key_create(key: *mut Key, destructor: Option<Destructor>) -> c_int {
        // SAFETY: the caller's contract is pthread_key_create's, which `key_create` keeps.
        unsafe { key_create(key, destructor) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __wrap_pthread_key_delete(key: Key) -> c_int {
        // SAFETY: as pthread_key_delete.
        unsafe { key_delete(key) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __wrap_pthread_getspecific(key: Key) -> *mut c_void {
        // SAFETY: as pthread_getspecific.
        unsafe { getspecific(key) }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __wrap_pthread_setspecific(key: Key, value: *const c_void) -> c_int {
        // SAFETY: as pthread_setspecific.
        unsafe { setspecific(key, value) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The tests share the process's keys: one at a time.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn make(destructor: Option<Destructor>) -> Key {
        let mut key: Key = 0;
        assert_eq!(unsafe { key_create(&mut key, destructor) }, 0);
        assert!(decode(key).is_some(), "{key:#x}");
        key
    }

    fn value(n: usize) -> *const c_void {
        ptr::without_provenance(n)
    }

    #[test]
    fn there_are_more_keys_than_the_c_library_has_and_each_thread_has_its_own_values() {
        let _one = ONE_AT_A_TIME.lock();
        // glibc has 1024, bionic 128.
        let keys: Vec<Key> = (0..2000).map(|_| make(None)).collect();
        for (n, key) in keys.iter().enumerate() {
            assert!(unsafe { getspecific(*key) }.is_null());
            assert_eq!(unsafe { setspecific(*key, value(n + 1)) }, 0);
        }
        for (n, key) in keys.iter().enumerate() {
            assert_eq!(unsafe { getspecific(*key) }.addr(), n + 1);
        }
        let shared = keys.clone();
        std::thread::spawn(move || {
            for (n, key) in shared.iter().enumerate() {
                assert!(unsafe { getspecific(*key) }.is_null(), "another thread's value");
                assert_eq!(unsafe { setspecific(*key, value(n + 7)) }, 0);
                assert_eq!(unsafe { getspecific(*key) }.addr(), n + 7);
            }
        })
        .join()
        .unwrap();
        assert_eq!(unsafe { getspecific(keys[5]) }.addr(), 6, "this thread's own value stays");
        for key in keys {
            assert_eq!(unsafe { key_delete(key) }, 0);
        }
        assert_eq!(unsafe { key_delete(encode(1)) }, libc::EINVAL, "deleted twice");
    }

    static ENDED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    static LATER: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" fn note_end(value: *mut c_void) {
        ENDED.lock().unwrap().push(value.addr());
    }

    /// A destructor that leaves a value behind in another key: a later pass ends it.
    unsafe extern "C" fn note_end_and_set_later(value: *mut c_void) {
        ENDED.lock().unwrap().push(value.addr());
        let later = Key::from_ne_bytes((LATER.load(Ordering::Acquire) as u32).to_ne_bytes());
        assert_eq!(unsafe { setspecific(later, ptr::without_provenance(99)) }, 0);
    }

    #[test]
    fn destructors_run_when_a_thread_ends_in_passes_and_only_for_values_set() {
        let _one = ONE_AT_A_TIME.lock();
        ENDED.lock().unwrap().clear();
        let first = make(Some(note_end_and_set_later));
        let later = make(Some(note_end));
        let unset = make(Some(note_end));
        LATER.store(u64::from(bits(later)), Ordering::Release);
        std::thread::spawn(move || {
            assert_eq!(unsafe { setspecific(first, value(5)) }, 0);
            assert_eq!(unsafe { setspecific(unset, value(6)) }, 0);
            assert_eq!(unsafe { setspecific(unset, ptr::null()) }, 0);
        })
        .join()
        .unwrap();
        assert_eq!(*ENDED.lock().unwrap(), [5, 99]);
        for key in [first, later, unset] {
            assert_eq!(unsafe { key_delete(key) }, 0);
        }
    }

    #[test]
    fn a_key_made_in_a_deleted_keys_slot_starts_without_its_values_or_destructor() {
        let _one = ONE_AT_A_TIME.lock();
        ENDED.lock().unwrap().clear();
        let old = make(Some(note_end));
        let (set_tx, set_rx) = std::sync::mpsc::channel::<()>();
        let (key_tx, key_rx) = std::sync::mpsc::channel::<Key>();
        let thread = std::thread::spawn(move || {
            assert_eq!(unsafe { setspecific(old, value(3)) }, 0);
            set_tx.send(()).unwrap();
            let new = key_rx.recv().unwrap();
            assert!(unsafe { getspecific(new) }.is_null(), "the deleted key's value");
        });
        set_rx.recv().unwrap();
        assert_eq!(unsafe { setspecific(old, value(4)) }, 0);
        assert_eq!(unsafe { key_delete(old) }, 0);
        let new = make(None);
        assert_eq!(decode(new), decode(old), "the slot is reused");
        assert!(unsafe { getspecific(new) }.is_null());
        key_tx.send(new).unwrap();
        thread.join().unwrap();
        // The thread ended holding a value of the deleted key: its destructor did not run.
        assert!(ENDED.lock().unwrap().is_empty());
        assert_eq!(unsafe { key_delete(new) }, 0);
    }

    #[test]
    fn the_c_librarys_own_keys_pass_through() {
        let _one = ONE_AT_A_TIME.lock();
        let mut key: Key = 0;
        assert_eq!(unsafe { libc::pthread_key_create(&mut key, None) }, 0);
        assert!(decode(key).is_none());
        assert_eq!(unsafe { setspecific(key, value(11)) }, 0);
        assert_eq!(unsafe { libc::pthread_getspecific(key) }.addr(), 11);
        assert_eq!(unsafe { getspecific(key) }.addr(), 11);
        assert_eq!(unsafe { key_delete(key) }, 0);
    }
}

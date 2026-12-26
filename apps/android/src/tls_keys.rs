//! Virtualized POSIX TLS keys for Android Bionic (`PTHREAD_KEYS_MAX = 128`).
//!
//! On `aarch64-linux-android`, Rust's `std::thread_local!` uses `racy::LazyKey` (one Bionic
//! `pthread_key_t` per `thread_local!` with a destructor). Combined with ART, Qualcomm Adreno /
//! Vulkan, `libc++`, and `mimalloc`, Android 16 (SDK 36) exhausts all 128 process-wide keys and
//! aborts with `out of TLS keys, aborting`.
//!
//! Linked with `-Wl,--wrap=pthread_key_*` exclusively on the `opencode_android` cdylib, this
//! multiplexes up to 1,024 Rust TLS keys onto **one** real Bionic `pthread_key_t` (using Bionic's
//! own `calloc`/`free`, never recursing into `mimalloc`), leaving ~100+ real keys free for ART and
//! GPU drivers.
//!
//! Note: Android Bionic sets bit 31 (`0x8000_0000`, `KEY_VALID_FLAG`) on every valid
//! `pthread_key_t`, so valid real keys are negative when viewed as signed `c_int`. Always track
//! initialization with `REAL_KEY_READY` (`AtomicBool`), never `real_key < 0`.

#![allow(unsafe_code)]

use core::ffi::{c_int, c_void};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering};

const MAX_VKEYS: usize = 1024;
const VIRTUAL_BASE: u32 = 0x10_0000;
const DESTRUCTOR_ITERS: usize = 4;
const EINVAL: c_int = 22;
const ENOMEM: c_int = 12;

type Dtor = unsafe extern "C" fn(*mut c_void);

unsafe extern "C" {
    fn __real_pthread_key_create(key: *mut c_int, dtor: Option<Dtor>) -> c_int;
    fn __real_pthread_key_delete(key: c_int) -> c_int;
    fn __real_pthread_getspecific(key: c_int) -> *mut c_void;
    fn __real_pthread_setspecific(key: c_int, value: *const c_void) -> c_int;
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn free(ptr: *mut c_void);
}

#[repr(C)]
struct TlsTable {
    vals: [*mut c_void; MAX_VKEYS],
    gens: [u32; MAX_VKEYS],
}

static LOCK: AtomicBool = AtomicBool::new(false);
static REAL_KEY_READY: AtomicBool = AtomicBool::new(false);
static REAL_KEY: AtomicI32 = AtomicI32::new(0);
static SLOT_USED: [AtomicU8; MAX_VKEYS] = [const { AtomicU8::new(0) }; MAX_VKEYS];
static SLOT_GEN: [AtomicU32; MAX_VKEYS] = [const { AtomicU32::new(1) }; MAX_VKEYS];
static mut SLOT_DTORS: [Option<Dtor>; MAX_VKEYS] = [None; MAX_VKEYS];

struct LockGuard;

impl LockGuard {
    #[inline]
    fn lock() -> Self {
        while LOCK
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        Self
    }
}

impl Drop for LockGuard {
    #[inline]
    fn drop(&mut self) {
        LOCK.store(false, Ordering::Release);
    }
}

#[inline]
fn to_slot(key: c_int) -> Option<usize> {
    let k = key as u32;
    if k >= VIRTUAL_BASE && k < VIRTUAL_BASE + MAX_VKEYS as u32 {
        Some((k - VIRTUAL_BASE) as usize)
    } else {
        None
    }
}

unsafe extern "C" fn thread_dtor(raw_ptr: *mut c_void) {
    if raw_ptr.is_null() {
        return;
    }
    let ready = REAL_KEY_READY.load(Ordering::Acquire);
    let real_key = REAL_KEY.load(Ordering::Relaxed);
    // Keep table installed while running destructors so sibling TLS lookups remain valid.
    if ready {
        unsafe {
            let _ = __real_pthread_setspecific(real_key, raw_ptr);
        }
    }
    let table = raw_ptr.cast::<TlsTable>();
    for _ in 0..DESTRUCTOR_ITERS {
        let mut any_ran = false;
        for slot in 0..MAX_VKEYS {
            let val = unsafe { (*table).vals[slot] };
            if val.is_null() {
                continue;
            }
            unsafe {
                (*table).vals[slot] = ptr::null_mut();
            }
            let dtor = {
                let _g = LockGuard::lock();
                if SLOT_USED[slot].load(Ordering::Relaxed) == 1
                    && SLOT_GEN[slot].load(Ordering::Relaxed) == unsafe { (*table).gens[slot] }
                {
                    unsafe { SLOT_DTORS[slot] }
                } else {
                    None
                }
            };
            if let Some(f) = dtor {
                any_ran = true;
                unsafe {
                    f(val);
                }
            }
        }
        if !any_ran {
            break;
        }
    }
    if ready {
        unsafe {
            let _ = __real_pthread_setspecific(real_key, ptr::null());
        }
    }
    unsafe {
        free(raw_ptr);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn __wrap_pthread_key_create(key_out: *mut c_int, dtor: Option<Dtor>) -> c_int {
    if key_out.is_null() {
        return EINVAL;
    }
    let g = LockGuard::lock();
    if !REAL_KEY_READY.load(Ordering::Relaxed) {
        let mut real: c_int = 0;
        let rc = unsafe { __real_pthread_key_create(&raw mut real, Some(thread_dtor)) };
        if rc != 0 {
            return rc;
        }
        REAL_KEY.store(real, Ordering::Relaxed);
        REAL_KEY_READY.store(true, Ordering::Release);
    }
    for slot in 0..MAX_VKEYS {
        if SLOT_USED[slot].load(Ordering::Relaxed) == 0 {
            let next_gen = SLOT_GEN[slot].load(Ordering::Relaxed).wrapping_add(1).max(1);
            SLOT_GEN[slot].store(next_gen, Ordering::Release);
            unsafe {
                SLOT_DTORS[slot] = dtor;
            }
            SLOT_USED[slot].store(1, Ordering::Release);
            unsafe {
                *key_out = (VIRTUAL_BASE + slot as u32) as c_int;
            }
            return 0;
        }
    }
    drop(g);
    unsafe { __real_pthread_key_create(key_out, dtor) }
}

#[unsafe(no_mangle)]
pub extern "C" fn __wrap_pthread_key_delete(key: c_int) -> c_int {
    let Some(slot) = to_slot(key) else {
        return unsafe { __real_pthread_key_delete(key) };
    };
    let _g = LockGuard::lock();
    if SLOT_USED[slot].load(Ordering::Relaxed) == 0 {
        return EINVAL;
    }
    SLOT_USED[slot].store(0, Ordering::Release);
    unsafe {
        SLOT_DTORS[slot] = None;
    }
    let next_gen = SLOT_GEN[slot].load(Ordering::Relaxed).wrapping_add(1).max(1);
    SLOT_GEN[slot].store(next_gen, Ordering::Release);
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn __wrap_pthread_getspecific(key: c_int) -> *mut c_void {
    let Some(slot) = to_slot(key) else {
        return unsafe { __real_pthread_getspecific(key) };
    };
    if !REAL_KEY_READY.load(Ordering::Acquire) {
        return ptr::null_mut();
    }
    let real_key = REAL_KEY.load(Ordering::Relaxed);
    let raw = unsafe { __real_pthread_getspecific(real_key) };
    if raw.is_null() {
        return ptr::null_mut();
    }
    let table = raw.cast::<TlsTable>();
    if unsafe { (*table).gens[slot] } != SLOT_GEN[slot].load(Ordering::Acquire) {
        return ptr::null_mut();
    }
    unsafe { (*table).vals[slot] }
}

#[unsafe(no_mangle)]
pub extern "C" fn __wrap_pthread_setspecific(key: c_int, value: *const c_void) -> c_int {
    let Some(slot) = to_slot(key) else {
        return unsafe { __real_pthread_setspecific(key, value) };
    };
    if !REAL_KEY_READY.load(Ordering::Acquire) {
        return EINVAL;
    }
    let real_key = REAL_KEY.load(Ordering::Relaxed);
    let mut raw = unsafe { __real_pthread_getspecific(real_key) };
    if raw.is_null() {
        raw = unsafe { calloc(1, core::mem::size_of::<TlsTable>()) };
        if raw.is_null() {
            return ENOMEM;
        }
        let rc = unsafe { __real_pthread_setspecific(real_key, raw) };
        if rc != 0 {
            unsafe {
                free(raw);
            }
            return rc;
        }
    }
    let table = raw.cast::<TlsTable>();
    unsafe {
        (*table).gens[slot] = SLOT_GEN[slot].load(Ordering::Acquire);
        (*table).vals[slot] = value.cast_mut();
    }
    0
}

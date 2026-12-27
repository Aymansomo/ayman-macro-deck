//! Keypad key filter helper (ayman_hook.dll).
//!
//! The main app installs a `WH_KEYBOARD` hook with this DLL. The hook runs in
//! every desktop process that pumps messages. At that point Windows has
//! already queued Raw Input, which says which keyboard sent the key. The app
//! writes its Raw Input records into a shared memory block (layout below,
//! kept identical in `src-tauri/src/keyfilter.rs`). For a key bound to a
//! macro, the hook reads the record and discards the key only when the
//! selected keypad produced it. Keys from the main keyboard pass untouched.
//!
//! The DLL must stay small and must never panic: it is loaded into other
//! programs.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicIsize, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HINSTANCE, HMODULE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::SwitchToThread;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, WH_KEYBOARD,
};

const MAGIC: u32 = 0x4159_4D46;
const ENTRY_COUNT: usize = 128;
const RAW_TTL_MS: u32 = 300;
const WAIT_MS: u64 = 20;
const FLAG_EXTENDED: u16 = 1;
const FLAG_DOWN: u16 = 2;
const FLAG_DECK: u16 = 4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawEntry {
    seq: u32,
    tick: u32,
    scan: u16,
    flags: u16,
}

#[repr(C)]
struct FilterShared {
    magic: u32,
    capture_enabled: u32,
    injecting: u32,
    head: u32,
    bound: [u8; 512],
    _reserved: [u8; 24],
    entries: [RawEntry; ENTRY_COUNT],
    _pad: [u8; 4096 - 16 - 512 - 24 - ENTRY_COUNT * 12],
}

const _: () = assert!(std::mem::size_of::<FilterShared>() == 4096);

static VIEW: AtomicPtr<FilterShared> = AtomicPtr::new(ptr::null_mut());
static LAST: AtomicU32 = AtomicU32::new(0);
static SWALLOWED: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static HOOK: AtomicIsize = AtomicIsize::new(0);

unsafe fn load_u32(ptr: *const u32) -> u32 {
    (*(ptr as *const AtomicU32)).load(Ordering::Acquire)
}

fn shared() -> *mut FilterShared {
    let current = VIEW.load(Ordering::Acquire);
    if !current.is_null() {
        return current;
    }
    unsafe {
        let name: Vec<u16> = "Local\\AymanMacroDeckKeyboardFilter"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let Ok(mapping) =
            OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, PCWSTR(name.as_ptr()))
        else {
            return ptr::null_mut();
        };
        let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0);
        let _ = CloseHandle(mapping);
        if view.Value.is_null() {
            return ptr::null_mut();
        }
        let p = view.Value as *mut FilterShared;
        if (*p).magic != MAGIC {
            let _ = UnmapViewOfFile(view);
            return ptr::null_mut();
        }
        LAST.store(load_u32(&(*p).head), Ordering::Relaxed);
        VIEW.store(p, Ordering::Release);
        p
    }
}

/// Waits up to `WAIT_MS` for the Raw Input record of this key event. Returns
/// `Some(true)` when the selected keypad produced it, `Some(false)` when the
/// main keyboard did, and `None` when no record came (for example a key made
/// by another program).
unsafe fn match_raw(p: *mut FilterShared, scan: u16, extended: bool, down: bool) -> Option<bool> {
    let head_ptr = ptr::addr_of!((*p).head);
    let deadline = Instant::now() + Duration::from_millis(WAIT_MS);
    loop {
        let head = load_u32(head_ptr);
        let mut last = LAST.load(Ordering::Relaxed);
        if head.wrapping_sub(last) > ENTRY_COUNT as u32 {
            last = head.wrapping_sub(ENTRY_COUNT as u32);
        }
        let now = GetTickCount();
        while last != head {
            let seq = last.wrapping_add(1);
            let entry = ptr::read(ptr::addr_of!((*p).entries[((seq - 1) as usize) % ENTRY_COUNT]));
            if entry.seq == seq {
                let entry_extended = entry.flags & FLAG_EXTENDED != 0;
                let entry_down = entry.flags & FLAG_DOWN != 0;
                let age = now.wrapping_sub(entry.tick);
                if entry.scan == scan
                    && entry_extended == extended
                    && entry_down == down
                    && age <= RAW_TTL_MS
                {
                    LAST.store(seq, Ordering::Relaxed);
                    return Some(entry.flags & FLAG_DECK != 0);
                }
            }
            last = seq;
        }
        if Instant::now() >= deadline {
            // Skip records that arrived too late, so they cannot be matched to
            // a later press of the same key.
            LAST.store(load_u32(head_ptr), Ordering::Relaxed);
            return None;
        }
        let _ = SwitchToThread();
    }
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 || wparam.0 == 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let p = shared();
    if p.is_null() {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let lp = lparam.0;
    let scan = ((lp >> 16) & 0xFF) as u16;
    let extended = ((lp >> 24) & 1) != 0;
    let up = ((lp >> 31) & 1) != 0;
    let index = scan as usize + if extended { 256 } else { 0 };
    if index >= 512 || (*p).bound[index] == 0 {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    let word = index / 64;
    let bit = 1u64 << (index % 64);

    if up {
        // Always hide the release of a key whose press was hidden.
        if SWALLOWED[word].load(Ordering::Relaxed) & bit != 0 {
            SWALLOWED[word].fetch_and(!bit, Ordering::Relaxed);
            return LRESULT(1);
        }
        if load_u32(ptr::addr_of!((*p).capture_enabled)) != 1
            || load_u32(ptr::addr_of!((*p).injecting)) != 0
        {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        if let Some(deck) = match_raw(p, scan, extended, false) {
            if deck {
                return LRESULT(1);
            }
        }
        return CallNextHookEx(None, code, wparam, lparam);
    }

    // Auto-repeat of a key that is already hidden: hide it again without a new
    // lookup. The macro itself runs once, from the Raw Input path.
    if SWALLOWED[word].load(Ordering::Relaxed) & bit != 0 {
        return LRESULT(1);
    }
    if load_u32(ptr::addr_of!((*p).capture_enabled)) != 1
        || load_u32(ptr::addr_of!((*p).injecting)) != 0
    {
        return CallNextHookEx(None, code, wparam, lparam);
    }
    if let Some(deck) = match_raw(p, scan, extended, true) {
        if deck {
            SWALLOWED[word].fetch_or(bit, Ordering::Relaxed);
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Installs the keyboard filter on the calling thread. Returns 1 on success.
#[no_mangle]
pub extern "system" fn ayman_hook_install() -> i32 {
    unsafe {
        let mut module = HMODULE::default();
        let address = keyboard_hook as *const () as *const u16;
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address),
            &mut module,
        )
        .is_err()
        {
            return 0;
        }
        match SetWindowsHookExW(WH_KEYBOARD, Some(keyboard_hook), Some(HINSTANCE(module.0)), 0) {
            Ok(hook) => {
                HOOK.store(hook.0 as isize, Ordering::SeqCst);
                for word in &SWALLOWED {
                    word.store(0, Ordering::Relaxed);
                }
                1
            }
            Err(_) => 0,
        }
    }
}

/// Removes the keyboard filter from the calling thread. Returns 1 on success.
#[no_mangle]
pub extern "system" fn ayman_hook_uninstall() -> i32 {
    let raw = HOOK.swap(0, Ordering::SeqCst);
    if raw == 0 {
        return 1;
    }
    unsafe { UnhookWindowsHookEx(HHOOK(raw as *mut c_void)).is_ok() as i32 }
}

//! Bridge between the app and `ayman_hook.dll` (see `hook-dll/src/lib.rs`).
//!
//! The app writes three things into one shared memory block:
//! - which scan codes are bound to macros and whether capture is on,
//! - a ring of Raw Input key records (with the device that produced them),
//! - a counter that is nonzero while the app itself sends keys.
//! The helper DLL reads this block inside its keyboard hook. That hook runs
//! after Windows has generated Raw Input, so it knows which keyboard sent the
//! key. It hides a bound key only when the selected keypad sent it. The macro
//! itself still runs through the normal Raw Input path.

use std::collections::HashSet;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{fence, AtomicIsize, AtomicPtr, AtomicU32, Ordering};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, INVALID_HANDLE_VALUE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::SystemInformation::GetTickCount;

const MAGIC: u32 = 0x4159_4D46;
const MAPPING_NAME: &str = "Local\\AymanMacroDeckKeyboardFilter";
const ENTRY_COUNT: usize = 128;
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
static MAPPING: AtomicIsize = AtomicIsize::new(0);
static DLL: AtomicIsize = AtomicIsize::new(0);

fn view() -> *mut FilterShared {
    VIEW.load(Ordering::Acquire)
}

unsafe fn atomic_u32(ptr: *const u32) -> &'static AtomicU32 {
    &*(ptr as *const AtomicU32)
}

/// Creates the shared memory block and publishes the current bound keys.
/// Called on the Raw Input thread before it starts listening.
pub fn open() -> Result<(), String> {
    if !view().is_null() {
        return Ok(());
    }
    let name: Vec<u16> = MAPPING_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mapping = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            None,
            PAGE_READWRITE,
            0,
            std::mem::size_of::<FilterShared>() as u32,
            PCWSTR(name.as_ptr()),
        )
    }
    .map_err(|error| format!("cannot create keypad key filter memory: {}", error))?;
    let mapped = unsafe {
        MapViewOfFile(
            mapping,
            FILE_MAP_ALL_ACCESS,
            0,
            0,
            std::mem::size_of::<FilterShared>(),
        )
    };
    if mapped.Value.is_null() {
        unsafe {
            let _ = CloseHandle(mapping);
        }
        return Err("cannot map keypad key filter memory".to_string());
    }
    let pointer = mapped.Value as *mut FilterShared;
    unsafe {
        ptr::write_bytes(pointer as *mut u8, 0, std::mem::size_of::<FilterShared>());
        (*pointer).magic = MAGIC;
    }
    fence(Ordering::SeqCst);
    MAPPING.store(mapping.0 as isize, Ordering::SeqCst);
    VIEW.store(pointer, Ordering::Release);
    crate::keyboard::publish_filter();
    crate::logging::info("keypad key filter memory ready");
    Ok(())
}

/// Releases the shared memory block. Called when the Raw Input thread ends.
pub fn close() {
    let pointer = VIEW.swap(ptr::null_mut(), Ordering::AcqRel);
    if !pointer.is_null() {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: pointer as *mut c_void,
            });
        }
    }
    let mapping = MAPPING.swap(0, Ordering::AcqRel);
    if mapping != 0 {
        unsafe {
            let _ = CloseHandle(HANDLE(mapping as *mut c_void));
        }
    }
}

/// Records one Raw Input key event for the hook filter. Only the Raw Input
/// thread writes here.
pub fn record(scan: u16, extended: bool, down: bool, deck: bool) {
    let pointer = view();
    if pointer.is_null() {
        return;
    }
    unsafe {
        let head = atomic_u32(ptr::addr_of!((*pointer).head));
        let seq = head.load(Ordering::Relaxed).wrapping_add(1);
        let slot = ((seq - 1) as usize) % ENTRY_COUNT;
        let mut flags = 0u16;
        if extended {
            flags |= FLAG_EXTENDED;
        }
        if down {
            flags |= FLAG_DOWN;
        }
        if deck {
            flags |= FLAG_DECK;
        }
        ptr::write(
            ptr::addr_of_mut!((*pointer).entries[slot]),
            RawEntry {
                seq,
                tick: GetTickCount(),
                scan,
                flags,
            },
        );
        head.store(seq, Ordering::Release);
    }
}

/// Publishes the scan codes that are bound to macros.
pub fn set_bound(keys: &HashSet<(u16, bool)>) {
    let pointer = view();
    if pointer.is_null() {
        return;
    }
    unsafe {
        atomic_u32(ptr::addr_of!((*pointer).capture_enabled)).store(0, Ordering::Release);
        ptr::write_bytes((*pointer).bound.as_mut_ptr(), 0, 512);
        for &(scan, extended) in keys {
            let index = scan as usize + if extended { 256 } else { 0 };
            if index < 512 {
                (*pointer).bound[index] = 1;
            }
        }
        fence(Ordering::SeqCst);
    }
}

/// Turns keypad-key hiding on or off.
pub fn set_capture(enabled: bool) {
    let pointer = view();
    if pointer.is_null() {
        return;
    }
    unsafe {
        atomic_u32(ptr::addr_of!((*pointer).capture_enabled))
            .store(enabled as u32, Ordering::Release);
    }
}

/// Marks the time during which the app sends its own keys, so the hook never
/// hides or delays them.
pub struct InjectionGuard {
    active: bool,
}

impl InjectionGuard {
    pub fn new() -> Self {
        let pointer = view();
        if pointer.is_null() {
            return Self { active: false };
        }
        unsafe {
            let counter = atomic_u32(ptr::addr_of!((*pointer).injecting));
            let previous = counter.load(Ordering::SeqCst);
            counter.store(previous.saturating_add(1), Ordering::SeqCst);
        }
        Self { active: true }
    }
}

impl Drop for InjectionGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let pointer = view();
        if pointer.is_null() {
            return;
        }
        unsafe {
            let counter = atomic_u32(ptr::addr_of!((*pointer).injecting));
            let previous = counter.load(Ordering::SeqCst);
            counter.store(previous.saturating_sub(1), Ordering::SeqCst);
        }
    }
}

/// Loads `ayman_hook.dll` (next to the app) and installs its keyboard hook on
/// the calling thread. The thread must pump messages.
pub fn install_hook() -> Result<(), String> {
    if DLL.load(Ordering::SeqCst) != 0 {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|error| format!("cannot find app path: {}", error))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "cannot find app folder".to_string())?
        .to_path_buf();
    let candidates = [
        dir.join("ayman_hook.dll"),
        dir.join("resources").join("ayman_hook.dll"),
    ];
    let path = candidates
        .iter()
        .find(|candidate| candidate.exists())
        .ok_or_else(|| format!("ayman_hook.dll is missing in {}", dir.display()))?;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let module = unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) }
        .map_err(|error| format!("cannot load {}: {}", path.display(), error))?;
    let address = unsafe { GetProcAddress(module, PCSTR(b"ayman_hook_install\0".as_ptr())) };
    let Some(address) = address else {
        return Err("ayman_hook.dll has no install entry".to_string());
    };
    let install: unsafe extern "system" fn() -> i32 = unsafe { std::mem::transmute(address) };
    let installed = unsafe { install() };
    if installed == 0 {
        return Err("Windows refused to install the keypad key filter".to_string());
    }
    DLL.store(module.0 as isize, Ordering::SeqCst);
    Ok(())
}

/// Removes the keyboard hook from the calling thread. The DLL stays loaded.
pub fn uninstall_hook() {
    let module = DLL.load(Ordering::SeqCst);
    if module == 0 {
        return;
    }
    unsafe {
        let handle = HMODULE(module as *mut c_void);
        if let Some(address) = GetProcAddress(handle, PCSTR(b"ayman_hook_uninstall\0".as_ptr())) {
            let uninstall: unsafe extern "system" fn() -> i32 = std::mem::transmute(address);
            let _ = uninstall();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_layout_matches_the_helper() {
        assert_eq!(MAGIC, 0x4159_4D46);
        assert_eq!(std::mem::size_of::<FilterShared>(), 4096);
        assert_eq!(std::mem::size_of::<RawEntry>(), 12);
    }
}

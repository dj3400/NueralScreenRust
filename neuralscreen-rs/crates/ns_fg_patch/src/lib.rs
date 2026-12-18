//! `ns_fg_patch.dll` - injected into the neural worker process.
//!
//! DLSS Frame Generation (`nvngx_dlssg.dll` 310.9.16) ships its optical-flow
//! and blending kernels only as `sm_89` / `sm_120` images plus PTX.  On an
//! Ampere card (sm_86) the driver therefore rejects the module with
//! `NvAPI_D3D12_CreateCuModule -> -1` and the feature create fails with
//! `0xBAD00002` (PlatformError).
//!
//! This DLL hooks `nvapi64.dll!nvapi_QueryInterface` in the worker process and
//! wraps `NvAPI_D3D12_CreateCuModule` (interface id `0xAD1A677D`).  When the
//! runtime hands over a fatbin that has no compatible cubin, the wrapper
//! rebuilds a single-entry fatbin from the embedded uncompressed `sm_89` PTX,
//! retargets `.target sm_89` to `.target sm_86` (both in the PTX text and in
//! the fatbin entry header's architecture word) and lets the NVIDIA driver
//! JIT-compile it for the local GPU.  Nothing on disk is modified.

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::mem::{size_of, transmute};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryW,
};
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualProtect, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT,
    MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_NOACCESS, PAGE_PROTECTION_FLAGS,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

#[link(name = "kernel32")]
extern "system" {
    fn CreateThread(
        lp_thread_attributes: *mut c_void,
        dw_stack_size: usize,
        lp_start_address: Option<unsafe extern "system" fn(*mut c_void) -> u32>,
        lp_parameter: *mut c_void,
        dw_creation_flags: u32,
        lp_thread_id: *mut u32,
    ) -> *mut c_void;
}

const QI_CREATE_CU_MODULE: u32 = 0xAD1A677D;
const FATBIN_MAGIC: [u8; 4] = [0x50, 0xED, 0x55, 0xBA];

type CuModuleFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut c_void) -> i32;
type QiFn = unsafe extern "system" fn(u32) -> *mut c_void;

static TRAMPOLINE_QI: OnceLock<usize> = OnceLock::new();
static REAL_CREATE_MODULE: OnceLock<usize> = OnceLock::new();
static INSTALLED: AtomicBool = AtomicBool::new(false);
static TARGET_SM: OnceLock<u32> = OnceLock::new();
static LOG: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();

fn log_line(line: &str) {
    let debug = std::env::var("NS_FG_PATCH_DEBUG").map(|v| v != "0").unwrap_or(false);
    if !debug {
        return;
    }
    let m = LOG.get_or_init(|| {
        let path = std::env::var("NS_FG_PATCH_LOG")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                let dir = std::env::var("NS_SPY_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| std::env::temp_dir());
                dir.join("ns_fg_patch.log")
            });
        Mutex::new(OpenOptions::new().create(true).append(true).open(path).ok())
    });
    if let Ok(mut guard) = m.lock() {
        if let Some(f) = guard.as_mut() {
            let _ = writeln!(f, "{}", line);
            let _ = f.flush();
        }
    }
}

fn readable(ptr: *const c_void, len: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let q = unsafe {
        VirtualQuery(
            ptr,
            &mut mbi,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if q == 0 || mbi.State != MEM_COMMIT {
        return false;
    }
    if (mbi.Protect & PAGE_NOACCESS) != 0 || (mbi.Protect & PAGE_GUARD) != 0 {
        return false;
    }
    let a = ptr as usize;
    let e = a.wrapping_add(len);
    let region_end = (mbi.BaseAddress as usize).wrapping_add(mbi.RegionSize);
    e > a && e <= region_end
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}
fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn rd_u64(b: &[u8], off: usize) -> Option<u64> {
    b.get(off..off + 8).map(|s| {
        u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
    })
}

/// Queries the real compute capability of the local GPU through the CUDA
/// driver API (`nvcuda.dll`).  Returns e.g. 75 (RTX 20 Turing), 86
/// (RTX 30 Ampere), 89 (RTX 40 Ada), 120 (RTX 50 Blackwell).
/// The worker's architecture spoof makes DLSS-G think it is on a newer card,
/// so this must come from the driver, not from NvAPI_GPU_GetArchInfo.
fn actual_sm() -> u32 {
    type CuInit = unsafe extern "system" fn(u32) -> i32;
    type CuDeviceGet = unsafe extern "system" fn(*mut i32, i32) -> i32;
    type CuDeviceGetAttribute = unsafe extern "system" fn(*mut i32, i32, i32) -> i32;
    const CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR: i32 = 75;
    const CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR: i32 = 76;

    unsafe {
        let name: Vec<u16> = "nvcuda.dll".encode_utf16().chain(std::iter::once(0)).collect();
        let mut module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            module = LoadLibraryW(name.as_ptr());
        }
        if module.is_null() {
            log_line("nvcuda.dll not found; FG target SM fallback sm_75");
            return 75;
        }
        let get = |n: &[u8]| -> usize {
            GetProcAddress(module, n.as_ptr()).map(|f| f as usize).unwrap_or(0)
        };
        let init_p = get(b"cuInit\0");
        let dev_get_p = get(b"cuDeviceGet\0");
        let attr_p = get(b"cuDeviceGetAttribute\0");
        if init_p == 0 || dev_get_p == 0 || attr_p == 0 {
            log_line("nvcuda driver exports missing; FG target SM fallback sm_75");
            return 75;
        }
        let cu_init: CuInit = transmute(init_p);
        let cu_device_get: CuDeviceGet = transmute(dev_get_p);
        let cu_device_get_attr: CuDeviceGetAttribute = transmute(attr_p);
        if cu_init(0) != 0 {
            log_line("cuInit failed; FG target SM fallback sm_75");
            return 75;
        }
        let mut dev: i32 = 0;
        if cu_device_get(&mut dev, 0) != 0 {
            log_line("cuDeviceGet failed; FG target SM fallback sm_75");
            return 75;
        }
        let mut major: i32 = 0;
        let mut minor: i32 = 0;
        if cu_device_get_attr(&mut major, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR, dev) != 0
            || cu_device_get_attr(&mut minor, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR, dev) != 0
        {
            log_line("cuDeviceGetAttribute failed; FG target SM fallback sm_75");
            return 75;
        }
        let sm = (major.max(0) as u32) * 10 + minor.max(0) as u32;
        if sm < 50 || sm > 200 {
            log_line(&format!("implausible SM {}; FG target SM fallback sm_75", sm));
            return 75;
        }
        sm
    }
}

fn target_sm() -> u32 {
    *TARGET_SM.get_or_init(|| {
        if let Ok(v) = std::env::var("NS_FG_TARGET_SM") {
            if let Ok(sm) = v.trim().parse::<u32>() {
                if sm >= 50 && sm <= 200 {
                    log_line(&format!("NS_FG_TARGET_SM override: sm_{}", sm));
                    return sm;
                }
            }
        }
        let sm = actual_sm();
        log_line(&format!("local GPU compute capability: sm_{}", sm));
        sm
    })
}

/// Returns a rebuilt fatbin whose only entry is the embedded uncompressed
/// sm_89 PTX retargeted to `target_sm` (sm_75 for RTX 20, sm_86 for RTX 30),
/// or None when the driver should see the original fatbin (RTX 40/50 have a
/// compatible cubin/PTX, or the fatbin already carries an older cubin).
fn patch_fatbin_to_target(src: &[u8], target_sm: u32) -> Option<Vec<u8>> {
    if src.len() < 16 || src[0..4] != FATBIN_MAGIC {
        return None;
    }
    let mut fat_size = rd_u64(src, 8)? as usize;
    if 16usize.checked_add(fat_size)? > src.len() {
        fat_size = src.len() - 16;
    }
    let end = 16 + fat_size;
    let mut pos = 16usize;
    let mut chosen: Option<(usize, usize, usize, usize)> = None; // off, eh, padded, payload
    let mut has_compatible_cubin = false;

    while pos + 16 <= end {
        let kind = rd_u16(src, pos)?;
        let eh = rd_u16(src, pos + 4)? as usize;
        let padded = rd_u64(src, pos + 8)? as usize;
        if eh < 16 || pos.checked_add(eh)?.checked_add(padded)? > end + 8 {
            break;
        }
        let payload = pos + eh;
        let payload_slice = src.get(payload..payload.saturating_add(padded))?;
        if kind == 2 && padded >= 64 && payload_slice.starts_with(b"\x7fELF") {
            let flags = rd_u32(payload_slice, 48)?;
            if (flags & 0xFF) <= target_sm {
                has_compatible_cubin = true;
            }
        }
        if kind == 1 && chosen.is_none() && padded > 32 {
            // Compressed PTX starts with LZ4 magic 28 b5 2f fd and is skipped.
            if find_subslice(payload_slice, b".target sm_89").is_some() {
                let payload_size = rd_u32(src, pos + 16)? as usize;
                chosen = Some((pos, eh, padded, payload_size));
            }
        }
        pos += eh + padded;
    }
    if has_compatible_cubin {
        return None;
    }
    let (pos, eh, padded, payload_size) = chosen?;
    if eh < 32 || pos + eh > src.len() {
        return None;
    }
    let mut out = Vec::with_capacity(16 + eh + padded);
    out.extend_from_slice(&src[0..16]);
    out[8..16].copy_from_slice(&((eh + padded) as u64).to_le_bytes());
    out.extend_from_slice(&src[pos..pos + eh]);
    // Entry header +28 is the SM architecture word (0x59 sm_89, 0x78 sm_120,
    // 0x56 sm_86, 0x4b sm_75).
    out[16 + 28..16 + 32].copy_from_slice(&target_sm.to_le_bytes());
    out.extend_from_slice(&src[pos + eh..pos + eh + padded]);

    let text_start = 16 + eh;
    let text_end = text_start + payload_size.min(padded);
    let needle = b".target sm_89";
    let sm_bytes = format!("{:02}", target_sm);
    let sb = sm_bytes.as_bytes();
    let mut i = text_start;
    let mut patched = 0;
    while i + needle.len() <= text_end {
        if &out[i..i + needle.len()] == needle {
            out[i + 11] = sb[0];
            out[i + 12] = sb[1];
            patched += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    if patched == 0 {
        return None;
    }
    log_line(&format!(
        "patched fatbin: {} -> {} bytes ({} PTX target(s) retargeted to sm_{})",
        src.len(),
        out.len(),
        patched,
        target_sm
    ));
    Some(out)
}

unsafe extern "system" fn hook_create_cu_module(
    a: *mut c_void,
    b: *mut c_void,
    c: u32,
    d: *mut c_void,
) -> i32 {
    let real = REAL_CREATE_MODULE.get_or_init(|| {
        let tramp = TRAMPOLINE_QI.get().copied().unwrap_or(0);
        if tramp == 0 {
            return 0;
        }
        let qi: QiFn = transmute(tramp);
        qi(QI_CREATE_CU_MODULE) as usize
    });
    if *real == 0 {
        return -99;
    }
    let real_fn: CuModuleFn = transmute(*real);

    let mut use_b = b;
    let mut use_c = c;
    let mut patched_keep: Option<Vec<u8>> = None;

    let sm = target_sm();
    // RTX 40 (sm_89) and RTX 50 (sm_120) have matching cubin/PTX in the
    // runtime; only RTX 20 (sm_75) and RTX 30 (sm_86) need the sm_89 PTX
    // retargeted.
    if sm < 89 && c > 16 && readable(b as *const c_void, 16) {
        let src = std::slice::from_raw_parts(b as *const u8, c as usize);
        if let Some(new_buf) = patch_fatbin_to_target(src, sm) {
            use_b = new_buf.as_ptr() as *mut c_void;
            use_c = new_buf.len() as u32;
            patched_keep = Some(new_buf);
        }
    }

    let r = real_fn(a, use_b, use_c, d);

    if let Some(buf) = patched_keep {
        // Keep the rebuilt image alive for the lifetime of the process: the
        // CUDA driver may keep references into a loaded module image.
        std::mem::forget(buf);
    }
    if r != 0 {
        log_line(&format!("CreateCuModule(len={}) -> {}", c, r));
    }
    r
}

unsafe extern "system" fn hook_qi(id: u32) -> *mut c_void {
    if id == QI_CREATE_CU_MODULE {
        return hook_create_cu_module as *const () as usize as *mut c_void;
    }
    if let Some(&tramp) = TRAMPOLINE_QI.get() {
        let qi: QiFn = transmute(tramp);
        return qi(id);
    }
    std::ptr::null_mut()
}

unsafe fn install_hook() {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let name: Vec<u16> = "nvapi64.dll".encode_utf16().chain(std::iter::once(0)).collect();
    let mut module = GetModuleHandleW(name.as_ptr());
    if module.is_null() {
        let mut sys_dir = [0u16; 260];
        let n = GetSystemDirectoryW(sys_dir.as_mut_ptr(), sys_dir.len() as u32) as usize;
        if n > 0 && n + 14 < sys_dir.len() {
            let suffix: Vec<u16> = "\\nvapi64.dll".encode_utf16().collect();
            sys_dir[n..n + suffix.len()].copy_from_slice(&suffix);
            sys_dir[n + suffix.len()] = 0;
            module = LoadLibraryW(sys_dir.as_ptr());
        }
    }
    if module.is_null() {
        log_line("nvapi64.dll not found; FG patch not installed");
        INSTALLED.store(false, Ordering::SeqCst);
        return;
    }
    let proc_name = b"nvapi_QueryInterface\0";
    let Some(qi_proc) = GetProcAddress(module, proc_name.as_ptr()) else {
        log_line("nvapi_QueryInterface not found");
        INSTALLED.store(false, Ordering::SeqCst);
        return;
    };
    let qi_ptr = qi_proc as usize as *mut u8;
    if qi_ptr.is_null() {
        log_line("nvapi_QueryInterface not found");
        INSTALLED.store(false, Ordering::SeqCst);
        return;
    }
    let expect: [u8; 12] = [
        0x48, 0x89, 0x5c, 0x24, 0x08, 0x57, 0x48, 0x83, 0xec, 0x20, 0x8b, 0xf9,
    ];
    let prologue = std::slice::from_raw_parts(qi_ptr, 12);
    if prologue != expect {
        log_line(&format!(
            "unexpected nvapi_QueryInterface prologue {:02x?}; refusing to hook",
            prologue
        ));
        INSTALLED.store(false, Ordering::SeqCst);
        return;
    }
    let tramp = VirtualAlloc(
        std::ptr::null(),
        64,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_EXECUTE_READWRITE,
    ) as *mut u8;
    if tramp.is_null() {
        log_line("VirtualAlloc trampoline failed");
        INSTALLED.store(false, Ordering::SeqCst);
        return;
    }
    std::ptr::copy_nonoverlapping(qi_ptr, tramp, 12);
    // mov rax, qi+12 ; jmp rax
    tramp.add(12).write(0x48);
    tramp.add(13).write(0xB8);
    let cont = (qi_ptr as usize + 12) as u64;
    std::ptr::copy_nonoverlapping(cont.to_le_bytes().as_ptr(), tramp.add(14), 8);
    tramp.add(22).write(0xFF);
    tramp.add(23).write(0xE0);
    let _ = TRAMPOLINE_QI.set(tramp as usize);

    let mut old_protect: PAGE_PROTECTION_FLAGS = 0;
    if VirtualProtect(
        qi_ptr as *const c_void,
        12,
        PAGE_EXECUTE_READWRITE,
        &mut old_protect,
    ) == 0
    {
        log_line("VirtualProtect failed");
        INSTALLED.store(false, Ordering::SeqCst);
        return;
    }
    let mut patch = [0u8; 12];
    patch[0] = 0x48;
    patch[1] = 0xB8;
    let hook_addr = hook_qi as *const () as usize as u64;
    patch[2..10].copy_from_slice(&hook_addr.to_le_bytes());
    patch[10] = 0xFF;
    patch[11] = 0xE0;
    std::ptr::copy_nonoverlapping(patch.as_ptr(), qi_ptr, 12);
    let mut dummy: PAGE_PROTECTION_FLAGS = 0;
    VirtualProtect(qi_ptr as *const c_void, 12, old_protect, &mut dummy);
    FlushInstructionCache(GetCurrentProcess(), qi_ptr as *const c_void, 12);
    log_line("nvapi64!nvapi_QueryInterface hooked; DLSS-G sm_89 PTX -> local-SM patch active (RTX 20/30)");
}

static REAL_SET_AFFINITY: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn hook_set_affinity(hwnd: *mut c_void, aff: u32) -> i32 {
    type Fn = unsafe extern "system" fn(*mut c_void, u32) -> i32;
    let real = REAL_SET_AFFINITY.load(Ordering::SeqCst);
    if real == 0 {
        return 0;
    }
    let f: Fn = transmute(real);
    let force = std::env::var("NS_FG_ALLOW_CAPTURE")
        .map(|v| v == "1")
        .unwrap_or(false);
    if force {
        let r = f(hwnd, 0);
        log_line(&format!(
            "diagnostic: SetWindowDisplayAffinity({:#x}) answered as 0 (capture allowed), ret={}",
            aff, r
        ));
        r
    } else {
        f(hwnd, aff)
    }
}

/// Diagnostic-only (enabled by NS_FG_ALLOW_CAPTURE=1): patch the worker's IAT
/// entry for user32!SetWindowDisplayAffinity so the worker's overlay can be
/// inspected by normal screen-capture tooling. Without the env var this does
/// nothing at all.
unsafe fn install_capture_hook() {
    if std::env::var("NS_FG_ALLOW_CAPTURE").map(|v| v != "1").unwrap_or(true) {
        return;
    }
    let base = GetModuleHandleW(std::ptr::null());
    if base.is_null() {
        return;
    }
    let b = base as *const u8;
    let e_lfanew = *(b.add(0x3c) as *const u32) as usize;
    let nt = b.add(e_lfanew);
    if *(nt as *const u32) != 0x0000_4550 {
        return;
    }
    let opt = nt.add(24);
    let magic = *(opt as *const u16);
    if magic != 0x20b {
        return;
    }
    let import_rva = *(opt.add(120) as *const u32) as usize;
    let import_size = *(opt.add(124) as *const u32) as usize;
    if import_rva == 0 || import_size == 0 {
        return;
    }
    let mut desc = b.add(import_rva);
    loop {
        let oft = *(desc as *const u32) as usize;
        let name_rva = *(desc.add(12) as *const u32) as usize;
        let ft = *(desc.add(16) as *const u32) as usize;
        if name_rva == 0 && ft == 0 {
            break;
        }
        let dll = std::ffi::CStr::from_ptr(b.add(name_rva) as *const i8)
            .to_string_lossy()
            .to_ascii_lowercase();
        if dll == "user32.dll" || dll == "user32" {
            let lookup = if oft != 0 { oft } else { ft };
            let mut i = 0usize;
            loop {
                let thunk = *(b.add(lookup + i * 8) as *const u64);
                if thunk == 0 {
                    break;
                }
                if thunk & 0x8000_0000_0000_0000 == 0 {
                    let name = b.add(thunk as usize + 2) as *const i8;
                    if std::ffi::CStr::from_ptr(name).to_bytes() == b"SetWindowDisplayAffinity" {
                        let slot = b.add(ft + i * 8) as *mut u64;
                        let real = *slot as usize;
                        REAL_SET_AFFINITY.store(real, Ordering::SeqCst);
                        let mut old: PAGE_PROTECTION_FLAGS = 0;
                        if VirtualProtect(
                            slot as *const c_void,
                            8,
                            PAGE_EXECUTE_READWRITE,
                            &mut old,
                        ) != 0
                        {
                            *slot = hook_set_affinity as *const () as usize as u64;
                            let mut dummy: PAGE_PROTECTION_FLAGS = 0;
                            VirtualProtect(slot as *const c_void, 8, old, &mut dummy);
                            log_line("diagnostic: user32!SetWindowDisplayAffinity IAT hooked");
                        }
                        return;
                    }
                }
                i += 1;
            }
        }
        desc = desc.add(20);
    }
}

unsafe extern "system" fn install_thread(_param: *mut c_void) -> u32 {
    install_capture_hook();
    install_hook();
    0
}

#[no_mangle]
pub extern "system" fn DllMain(_hinst: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == 1 {
        // DLL_PROCESS_ATTACH: do the loader-sensitive work on our own thread.
        unsafe {
            let th = CreateThread(
                std::ptr::null_mut(),
                0,
                Some(install_thread),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
            );
            if !th.is_null() {
                windows_sys::Win32::Foundation::CloseHandle(th);
            }
        }
    }
    1
}

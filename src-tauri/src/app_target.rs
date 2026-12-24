use windows::Win32::Foundation::{CloseHandle, HWND, MAX_PATH};
use windows::Win32::System::ProcessStatus::K32GetModuleBaseNameW;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

pub fn foreground_process_name() -> Option<String> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0 == std::ptr::null_mut() {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let len = K32GetModuleBaseNameW(handle, None, &mut buf);
        let _ = CloseHandle(handle);
        if len == 0 {
            return None;
        }
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        if name.trim().is_empty() { None } else { Some(name) }
    }
}

pub fn is_process_allowed(target: &str) -> bool {
    let t = target.trim();
    if t.is_empty() {
        return true; // empty = global/all apps
    }
    let t_lower = t.to_lowercase();
    let Some(current) = foreground_process_name() else {
        return false;
    };
    let c_lower = current.to_lowercase();

    // Support comma/semicolon-separated list and simple contains matching.
    for part in t_lower.split(|c: char| c == ',' || c == ';' || c == '\n') {
        let p = part.trim();
        if p.is_empty() { continue; }
        let p = p.strip_suffix(".exe").unwrap_or(p);
        let c_norm = c_lower.strip_suffix(".exe").unwrap_or(&c_lower);
        if c_norm == p || c_norm.contains(p) || p.contains(c_norm) {
            return true;
        }
    }
    false
}

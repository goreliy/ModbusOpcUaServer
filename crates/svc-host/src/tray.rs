//! Windows notification-area lifecycle. Services in session 0 deliberately do not use this.
#[cfg(windows)]
mod native {
    use std::{
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, AtomicIsize, Ordering},
            Arc,
        },
        thread,
    };
    use windows_sys::Win32::{
        Foundation::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    };
    const EVENT: u32 = WM_APP + 17;
    unsafe fn network_icon() -> HICON {
        let mut pixels = [0u8; 32 * 32 * 4];
        for y in 0..32 {
            for x in 0..32 {
                let node = ((5..12).contains(&x) && (5..12).contains(&y))
                    || ((20..27).contains(&x) && (5..12).contains(&y))
                    || ((12..20).contains(&x) && (21..28).contains(&y));
                let wire = ((8..24).contains(&x) && (14..17).contains(&y))
                    || ((7..10).contains(&x) && (11..16).contains(&y))
                    || ((22..25).contains(&x) && (11..16).contains(&y))
                    || ((14..17).contains(&x) && (15..23).contains(&y));
                let offset = (y * 32 + x) * 4;
                let color = if node || wire {
                    [255, 255, 255, 255]
                } else {
                    [185, 108, 24, 255]
                };
                pixels[offset..offset + 4].copy_from_slice(&color);
            }
        }
        CreateIcon(
            std::ptr::null_mut(),
            32,
            32,
            1,
            32,
            [0u8; 128].as_ptr(),
            pixels.as_ptr(),
        )
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    struct State {
        stop: Arc<AtomicBool>,
        config: PathBuf,
    }
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_NCCREATE {
            let cs = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if msg == EVENT && !state.is_null() {
            if lp as u32 == WM_RBUTTONUP || lp as u32 == WM_LBUTTONUP {
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, 1, wide("Открыть конфигуратор").as_ptr());
                AppendMenuW(menu, MF_STRING, 2, wide("Остановить сервер").as_ptr());
                let mut point: POINT = std::mem::zeroed();
                GetCursorPos(&mut point);
                SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    0,
                    hwnd,
                    std::ptr::null(),
                );
                DestroyMenu(menu);
                PostMessageW(hwnd, WM_NULL, 0, 0);
                if cmd == 2 {
                    (*state).stop.store(true, Ordering::Release);
                }
                if cmd == 1 {
                    if let Ok(exe) = std::env::current_exe() {
                        let _ =
                            std::process::Command::new(exe.with_file_name("opc-modbus-config.exe"))
                                .arg("--config")
                                .arg(&(*state).config)
                                .spawn();
                    }
                }
            }
            return 0;
        }
        if msg == WM_CLOSE {
            DestroyWindow(hwnd);
            return 0;
        }
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
    pub struct Tray {
        pub stop: Arc<AtomicBool>,
        hwnd: Arc<AtomicIsize>,
        thread: Option<thread::JoinHandle<()>>,
    }
    impl Tray {
        pub fn new(config: PathBuf) -> Self {
            let stop = Arc::new(AtomicBool::new(false));
            let hwnd = Arc::new(AtomicIsize::new(0));
            let (flag, window) = (stop.clone(), hwnd.clone());
            let thread = thread::spawn(move || unsafe {
                let state = State { stop: flag, config };
                let class = wide("OpcModbusTray");
                let instance = GetModuleHandleW(std::ptr::null());
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(proc),
                    hInstance: instance,
                    lpszClassName: class.as_ptr(),
                    ..std::mem::zeroed()
                };
                RegisterClassW(&wc);
                let h = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    class.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    instance,
                    &state as *const _ as *const _,
                );
                if h.is_null() {
                    tracing::warn!("Cannot create tray window");
                    return;
                }
                window.store(h as isize, Ordering::Release);
                let mut icon: NOTIFYICONDATAW = std::mem::zeroed();
                icon.cbSize = std::mem::size_of_val(&icon) as u32;
                icon.hWnd = h;
                icon.uID = 1;
                icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                icon.uCallbackMessage = EVENT;
                let custom_icon = network_icon();
                icon.hIcon = if custom_icon.is_null() {
                    LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
                } else {
                    custom_icon
                };
                let tip = wide("OPC Modbus Server — управление сервером");
                icon.szTip[..tip.len()].copy_from_slice(&tip);
                if Shell_NotifyIconW(NIM_ADD, &icon) == 0 {
                    tracing::warn!("Cannot add tray icon");
                }
                let taskbar = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
                let mut message: MSG = std::mem::zeroed();
                while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                    if message.message == taskbar {
                        Shell_NotifyIconW(NIM_ADD, &icon);
                    }
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                Shell_NotifyIconW(NIM_DELETE, &icon);
                if !custom_icon.is_null() {
                    DestroyIcon(custom_icon);
                }
                window.store(0, Ordering::Release);
            });
            Self {
                stop,
                hwnd,
                thread: Some(thread),
            }
        }
        pub fn stop_requested(&self) -> bool {
            self.stop.load(Ordering::Acquire)
        }
    }
    impl Drop for Tray {
        fn drop(&mut self) {
            // Wait until creation completes before posting, including fast startup failures.
            for _ in 0..100 {
                let h = self.hwnd.load(Ordering::Acquire);
                if h != 0 {
                    unsafe {
                        PostMessageW(h as HWND, WM_CLOSE, 0, 0);
                    }
                    break;
                }
                if self.thread.as_ref().is_some_and(|t| t.is_finished()) {
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}
#[cfg(windows)]
pub use native::Tray;
#[cfg(not(windows))]
pub struct Tray;
#[cfg(not(windows))]
impl Tray {
    pub fn new(_: std::path::PathBuf) -> Self {
        Self
    }
    pub fn stop_requested(&self) -> bool {
        false
    }
}

/// Per-user companion for an SCM service; it never starts another server.
#[cfg(windows)]
pub fn monitor(config: std::path::PathBuf) {
    use windows_sys::Win32::{
        Foundation::*, System::Threading::CreateMutexW, UI::WindowsAndMessaging::*,
    };
    struct Guard(HANDLE);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let config = std::fs::canonicalize(&config).unwrap_or(config);
    let name: Vec<u16> = format!("Local\\OpcModbusTray-{}", crate::mcp::config_id(&config))
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if mutex.is_null() {
        return;
    }
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let _guard = Guard(mutex);
    if exists {
        return;
    }
    let Ok(runtime) = tokio::runtime::Runtime::new() else {
        return;
    };
    runtime.block_on(async {
        let mut tray: Option<Tray> = None;
        loop {
            if let Ok(client) = crate::mcp::Client::connect(&config).await {
                if let Ok(status) = client.call("server_status", serde_json::json!({})).await {
                    if status["running"] == true {
                        if tray.is_none() {
                            tray = Some(Tray::new(config.clone()));
                        }
                        if tray.as_ref().is_some_and(|t| t.stop_requested()) {
                            if let Err(error) = client
                                .call("server_stop", serde_json::json!({"confirm":true}))
                                .await
                            {
                                let text: Vec<u16> = error.encode_utf16().chain(Some(0)).collect();
                                let title: Vec<u16> =
                                    "OPC Modbus Server".encode_utf16().chain(Some(0)).collect();
                                unsafe {
                                    MessageBoxW(
                                        std::ptr::null_mut(),
                                        text.as_ptr(),
                                        title.as_ptr(),
                                        MB_OK | MB_ICONERROR,
                                    );
                                }
                            }
                            tray = None;
                        }
                    } else {
                        tray = None;
                    }
                } else {
                    tray = None;
                }
            } else {
                tray = None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(750)).await;
        }
    });
}
#[cfg(not(windows))]
pub fn monitor(_: std::path::PathBuf) {}

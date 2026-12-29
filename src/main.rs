#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    ERROR_SUCCESS, HWND, LPARAM, LRESULT, POINT, POINTL, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::Devices::Display::*;
use winreg::enums::*;
use winreg::RegKey;

const WM_TRAYICON: u32 = WM_APP + 1;
const WM_HOTKEY_1: i32 = 1;
const WM_HOTKEY_2: i32 = 2;
const WM_HOTKEY_3: i32 = 3;
const ID_MON_BASE: u32 = 1000;
const ID_REFRESH: u32 = 2000;
const ID_EXIT: u32 = 2001;

static MOVE_WINDOWS: AtomicBool = AtomicBool::new(true);

fn main() {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--select") => run_selector(),
        Some("--set") => {
            if let Some(n) = args.get(2).and_then(|s| s.parse::<usize>().ok()) {
                if let Err(e) = set_primary_monitor(n) {
                    show_error(&format!("Ошибка: {e}"));
                }
            }
        }
        Some("--install") => install_all(),
        Some("--uninstall") => uninstall_all(),
        Some("--restore") => {
            if let Err(e) = restore_all_monitors() {
                show_error(&e);
            }
        }
        Some("--daemon") => run_daemon(),
        _ => {
            // Двойной клик по exe: ставим всё и запускаем трей
            install_all();
            run_daemon();
        }
    }
}

// ---------- Установка / удаление ----------

fn exe_path() -> String {
    env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn install_all() {
    install_context_menu();
    install_autostart();
}

fn uninstall_all() {
    uninstall_context_menu();
    uninstall_autostart();
}

fn install_context_menu() {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let base = r"Software\Classes\DesktopBackground\Shell\PrimaryMonitorSwitcher";

    let (key, _) = hkcu.create_subkey(base).unwrap();
    key.set_value("MUIVerb", &"Сделать монитор главным").unwrap();
    key.set_value("SubCommands", &"").unwrap();

    let monitors = enumerate_monitors();

    for (i, mon) in monitors.iter().enumerate() {
        let sub_path = format!(r"{}\shell\mon{}", base, i);
        let (sub, _) = hkcu.create_subkey(&sub_path).unwrap();
        sub.set_value("MUIVerb", &mon.name).unwrap();

        let cmd_path = format!(r"{}\command", sub_path);
        let (cmd, _) = hkcu.create_subkey(&cmd_path).unwrap();
        let command = format!("\"{}\" --set {}", exe_path(), i);
        cmd.set_value("", &command).unwrap();
    }

    let sub_path = format!(r"{}\shell\refresh", base);
    let (sub, _) = hkcu.create_subkey(&sub_path).unwrap();
    sub.set_value("MUIVerb", &"Обновить список мониторов").unwrap();
    let cmd_path = format!(r"{}\command", sub_path);
    let (cmd, _) = hkcu.create_subkey(&cmd_path).unwrap();
    let command = format!("\"{}\" --install", exe_path());
    cmd.set_value("", &command).unwrap();

    let sub_path = format!(r"{}\shell\restore", base);
    let (sub, _) = hkcu.create_subkey(&sub_path).unwrap();
    sub.set_value("MUIVerb", &"Восстановить все мониторы").unwrap();
    let cmd_path = format!(r"{}\command", sub_path);
    let (cmd, _) = hkcu.create_subkey(&cmd_path).unwrap();
    let command = format!("\"{}\" --restore", exe_path());
    cmd.set_value("", &command).unwrap();
}

fn uninstall_context_menu() {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey_all(
        r"Software\Classes\DesktopBackground\Shell\PrimaryMonitorSwitcher",
    );
}

fn install_autostart() {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .unwrap();
    let cmd = format!("\"{}\" --daemon", exe_path());
    let _ = key.set_value("PrimaryMonitorSwitcher", &cmd);
}

fn uninstall_autostart() {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .unwrap();
    let _ = key.delete_value("PrimaryMonitorSwitcher");
}

// ---------- Демон ----------

fn run_daemon() {
    unsafe {
        let hinstance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap();
        let class_name = to_wide("PMonSwitcherClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(to_wide("Primary Monitor Switcher").as_ptr()),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )
        .unwrap();

        add_tray_icon(hwnd);

        let _ = RegisterHotKey(hwnd, WM_HOTKEY_1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x31);
        let _ = RegisterHotKey(hwnd, WM_HOTKEY_2, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x32);
        let _ = RegisterHotKey(hwnd, WM_HOTKEY_3, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x33);

        let hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            None,
            Some(on_window_show),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = UnhookWinEvent(hook);
        let _ = UnregisterHotKey(hwnd, WM_HOTKEY_1);
        let _ = UnregisterHotKey(hwnd, WM_HOTKEY_2);
        let _ = UnregisterHotKey(hwnd, WM_HOTKEY_3);
        remove_tray_icon(hwnd);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAYICON => {
            let event = lparam.0 as u32;
            if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            let idx = match id {
                WM_HOTKEY_1 => Some(0),
                WM_HOTKEY_2 => Some(1),
                WM_HOTKEY_3 => Some(2),
                _ => None,
            };
            if let Some(i) = idx {
                let _ = set_primary_monitor(i);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let menu = CreatePopupMenu().unwrap();

    let monitors = enumerate_monitors();
    for (i, m) in monitors.iter().enumerate() {
        let text = format!("{}{}", m.name, if m.is_primary { "  ✓" } else { "" });
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            ID_MON_BASE as usize + i,
            PCWSTR(to_wide(&text).as_ptr()),
        );
    }

    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        ID_REFRESH as usize,
        PCWSTR(to_wide("Обновить список").as_ptr()),
    );
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        ID_EXIT as usize,
        PCWSTR(to_wide("Выход").as_ptr()),
    );

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);

    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );

    let _ = DestroyMenu(menu);

    let cmd = cmd.0 as u32;
    if cmd >= ID_MON_BASE && cmd < ID_MON_BASE + 100 {
        let idx = (cmd - ID_MON_BASE) as usize;
        let _ = set_primary_monitor(idx);
    } else if cmd == ID_REFRESH {
        install_context_menu();
    } else if cmd == ID_EXIT {
        PostQuitMessage(0);
    }
}

unsafe fn add_tray_icon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        ..Default::default()
    };
    let tip = to_wide("Primary Monitor Switcher");
    let n = tip.len().min(nid.szTip.len());
    nid.szTip[..n].copy_from_slice(&tip[..n]);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

// ---------- Хук окон ----------

unsafe extern "system" fn on_window_show(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _tid: u32,
    _time: u32,
) {
    if !MOVE_WINDOWS.load(Ordering::Relaxed) {
        return;
    }
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.is_invalid() {
        return;
    }
    if !IsWindowVisible(hwnd).as_bool() {
        return;
    }
    if IsIconic(hwnd).as_bool() {
        return;
    }

    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if style & WS_CAPTION.0 == 0 {
        return;
    }

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let target = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);

    let mut rc = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rc);
    let center = POINT {
        x: (rc.left + rc.right) / 2,
        y: (rc.top + rc.bottom) / 2,
    };
    let current = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);

    if current == target {
        return;
    }

    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(target, &mut mi).as_bool() {
        return;
    }
    let work = mi.rcWork;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let x = work.left + ((work.right - work.left) - w) / 2;
    let y = work.top + ((work.bottom - work.top) - h) / 2;

    let _ = SetWindowPos(
        hwnd,
        None,
        x,
        y,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

// ---------- Мониторы ----------

struct MonitorInfo {
    name: String,
    is_primary: bool,
}

fn utf16_to_string(arr: &[u16]) -> String {
    let len = arr.iter().position(|&c| c == 0).unwrap_or(arr.len());
    String::from_utf16_lossy(&arr[..len])
}

fn query_active_paths(
) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>), String> {
    unsafe {
        let mut path_count: u32 = 0;
        let mut mode_count: u32 = 0;

        let rc =
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count);
        if rc != ERROR_SUCCESS {
            return Err(format!("GetDisplayConfigBufferSizes: {}", rc.0));
        }

        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> =
            (0..path_count).map(|_| std::mem::zeroed()).collect();
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> =
            (0..mode_count).map(|_| std::mem::zeroed()).collect();

        let rc = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        );
        if rc != ERROR_SUCCESS {
            return Err(format!("QueryDisplayConfig: {}", rc.0));
        }

        paths.truncate(path_count as usize);
        modes.truncate(mode_count as usize);
        Ok((paths, modes))
    }
}

fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut result = Vec::new();
    let (paths, modes) = match query_active_paths() {
        Ok(v) => v,
        Err(_) => return result,
    };

    unsafe {
        for path in paths.iter() {
            let mut source_name: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
            source_name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source_name.header.size =
                std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            source_name.header.adapterId = path.sourceInfo.adapterId;
            source_name.header.id = path.sourceInfo.id;
            let _ = DisplayConfigGetDeviceInfo(&mut source_name.header);

            let mut target_name: DISPLAYCONFIG_TARGET_DEVICE_NAME = std::mem::zeroed();
            target_name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target_name.header.size =
                std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            target_name.header.adapterId = path.targetInfo.adapterId;
            target_name.header.id = path.targetInfo.id;
            let _ = DisplayConfigGetDeviceInfo(&mut target_name.header);

            let device_name = utf16_to_string(&source_name.viewGdiDeviceName);
            let friendly = utf16_to_string(&target_name.monitorFriendlyDeviceName);

            let mode_idx = path.sourceInfo.Anonymous.modeInfoIdx as usize;
            let pos = if mode_idx < modes.len() {
                modes[mode_idx].Anonymous.sourceMode.position
            } else {
                POINTL { x: -1, y: -1 }
            };
            let is_primary = pos.x == 0 && pos.y == 0;

            let name = if friendly.is_empty() {
                format!("Монитор {}", device_name)
            } else {
                format!("{} ({})", friendly, device_name)
            };

            result.push(MonitorInfo { name, is_primary });
        }
    }

    result
}

// ---------- Установка главного ----------

fn set_primary_monitor(index: usize) -> Result<(), String> {
    unsafe {
        let (paths, mut modes) = query_active_paths()?;
        if index >= paths.len() {
            return Err(format!(
                "Монитор с индексом {} не найден (всего {})",
                index,
                paths.len()
            ));
        }

        let target_mode_idx = paths[index].sourceInfo.Anonymous.modeInfoIdx as usize;
        if target_mode_idx >= modes.len() {
            return Err("Некорректный modeInfoIdx".into());
        }

        let target_old_pos = modes[target_mode_idx].Anonymous.sourceMode.position;
        if target_old_pos.x == 0 && target_old_pos.y == 0 {
            return Ok(());
        }

        let mut current_primary: Option<usize> = None;
        for (i, p) in paths.iter().enumerate() {
            let mi = p.sourceInfo.Anonymous.modeInfoIdx as usize;
            if mi < modes.len() {
                let pos = modes[mi].Anonymous.sourceMode.position;
                if pos.x == 0 && pos.y == 0 {
                    current_primary = Some(i);
                    break;
                }
            }
        }

        if let Some(cp) = current_primary {
            let cp_mode_idx = paths[cp].sourceInfo.Anonymous.modeInfoIdx as usize;
            modes[cp_mode_idx].Anonymous.sourceMode.position = target_old_pos;
        }
        modes[target_mode_idx].Anonymous.sourceMode.position = POINTL { x: 0, y: 0 };

        let flags = SDC_USE_SUPPLIED_DISPLAY_CONFIG
            | SDC_APPLY
            | SDC_SAVE_TO_DATABASE
            | SDC_ALLOW_CHANGES;
        let rc = SetDisplayConfig(Some(&paths), Some(&modes), flags);
        if rc != 0 {
            return Err(format!("SetDisplayConfig: {}", rc));
        }

        Ok(())
    }
}

fn restore_all_monitors() -> Result<(), String> {
    unsafe {
        let mut path_count: u32 = 0;
        let mut mode_count: u32 = 0;

        let rc = GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &mut path_count, &mut mode_count);
        if rc != ERROR_SUCCESS {
            return Err(format!("GetDisplayConfigBufferSizes: {}", rc.0));
        }

        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> =
            (0..path_count).map(|_| std::mem::zeroed()).collect();
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> =
            (0..mode_count).map(|_| std::mem::zeroed()).collect();

        let rc = QueryDisplayConfig(
            QDC_ALL_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        );
        if rc != ERROR_SUCCESS {
            return Err(format!("QueryDisplayConfig: {}", rc.0));
        }

        paths.truncate(path_count as usize);
        modes.truncate(mode_count as usize);

        let flags = SDC_USE_SUPPLIED_DISPLAY_CONFIG
            | SDC_APPLY
            | SDC_SAVE_TO_DATABASE
            | SDC_ALLOW_CHANGES;
        let rc = SetDisplayConfig(Some(&paths), Some(&modes), flags);
        if rc != 0 {
            return Err(format!("SetDisplayConfig restore: {}", rc));
        }
        Ok(())
    }
}

// ---------- GUI ----------

fn run_selector() {
    let monitors = enumerate_monitors();
    if monitors.is_empty() {
        show_error("Не удалось получить список мониторов");
        return;
    }

    if monitors.len() <= 3 {
        let text = monitors
            .iter()
            .enumerate()
            .map(|(i, m)| {
                format!(
                    "[{}] {}{}",
                    i + 1,
                    m.name,
                    if m.is_primary {
                        "  <- текущий главный"
                    } else {
                        ""
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let msg = format!(
            "Какой монитор сделать главным?\n\n{}\n\nДа = 1, Нет = 2, Отмена = 3",
            text
        );

        let wide_msg = to_wide(&msg);
        let wide_title = to_wide("Главный монитор");

        let r = unsafe {
            MessageBoxW(
                None,
                PCWSTR(wide_msg.as_ptr()),
                PCWSTR(wide_title.as_ptr()),
                MB_YESNOCANCEL | MB_ICONQUESTION,
            )
        };

        let idx = if r == IDYES {
            Some(0)
        } else if r == IDNO {
            Some(1)
        } else if r == IDCANCEL {
            Some(2)
        } else {
            None
        };

        if let Some(i) = idx {
            if i < monitors.len() {
                if let Err(e) = set_primary_monitor(i) {
                    show_error(&e);
                }
            }
        }
    }
}

fn show_error(msg: &str) {
    let wide_msg = to_wide(msg);
    let wide_title = to_wide("Ошибка");
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide_msg.as_ptr()),
            PCWSTR(wide_title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
//! Core Win32 windowing for DockNotes:
//! - **Taskbar Widget Mode (`DockEdge::Taskbar`, Default)**:
//!   - Embeds `DockNotesTaskbarWidget` as a layered `WS_CHILD` of `Shell_TrayWnd`, automatically placed
//!     just left of `TrayNotifyWnd`, `TaskbarAudioWidget`, and `TaskbarBatteryWidget` so all your taskbar
//!     utilities sit side by side without overlapping!
//!   - Displays the Lucide `sticky-note` icon, active note count in **Geist SemiBold**, and colored vertical
//!     stripes for your active notes right on the Windows 11 taskbar.
//!   - Hovering or clicking the taskbar widget fans out the shingle deck (`DockNotesEdgeWidget`) directly
//!     above the taskbar with a 52ms per-card stagger.
//! - **Screen Edge Mode (`DockEdge::Right` / `DockEdge::Left`)**:
//!   - Slim pill anchored to the right or left screen edge that fans out horizontally on hover.
//! - Global hotkeys (`Win+Shift+N` new note, `Win+Shift+D` toggle visibility, `Win+Shift+F` search & archive).

use crate::i18n::{t, Lang};
use crate::notes::{self, ExportFormat, Note};
use crate::render::{self, DeckHit, DeckRenderInput, MAX_VISIBLE_CARDS};
use crate::settings::{self, DockEdge};
#[cfg(feature = "self-update")]
use crate::updater;
use crate::{diag, editor, init_com, notify, shell, wide};
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize,
};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const DOCK_CLASS: &str = "DockNotesEdgeWidget";
const TASKBAR_WIDGET_CLASS: &str = "DockNotesTaskbarWidget";
const WM_TRAYICON: u32 = WM_APP + 10;

const TIMER_ANIM: usize = 1;
const TIMER_MONITOR: usize = 2;

const HOTKEY_NEW_NOTE: i32 = 1; // Win + Shift + N
const HOTKEY_TOGGLE_DOCK: i32 = 2; // Win + Shift + D
const HOTKEY_SEARCH: i32 = 3; // Win + Shift + F

const CMD_NEW_NOTE: usize = 10;
const CMD_SEARCH_ARCHIVE: usize = 11;
const CMD_EDGE_TASKBAR: usize = 12;
const CMD_EDGE_RIGHT: usize = 13;
const CMD_EDGE_LEFT: usize = 14;
const CMD_MON_PRIMARY: usize = 15;
const CMD_MON_ALL: usize = 16;
const CMD_EXPORT_MD: usize = 20;
const CMD_EXPORT_TXT: usize = 21;
const CMD_EXPORT_JSON: usize = 22;
const CMD_SYNC_ENABLE: usize = 30;
const CMD_SYNC_OPEN: usize = 31;
const CMD_SYNC_DISABLE: usize = 32;
const CMD_TOGGLE_HIDE: usize = 40;
const CMD_AUTOSTART: usize = 41;
const CMD_CHECK_UPDATES: usize = 42;
const CMD_COPY_DIAG: usize = 43;
const CMD_EXIT: usize = 44;
const CMD_LANG_AUTO: usize = 50;
const CMD_LANG_BASE: usize = 51;

static INSTANCE_MUTEX: AtomicUsize = AtomicUsize::new(0);

struct DockApp {
    hwnd: HWND,
    taskbar_widget: HWND,
    taskbar_size: (i32, i32),
    taskbar_hovered: bool,
    taskbar_tracking: bool,
    taskbar_created_msg: u32,
    dpi: u32,
    light: bool,
    edge: DockEdge,
    hidden: bool,
    notes: Vec<Note>,
    deck_hovered: bool,
    tracking_mouse: bool,
    anim_progress: f32,
    hover_start: Option<Instant>,
    last_leave: Option<Instant>,
    last_tick: Instant,
    hovered_note_id: Option<i64>,
    hovered_header_btn: Option<u8>,
    scroll_offset: usize,
    dragging_note_id: Option<i64>,
    drag_current_y: i32,
    hits: Vec<DeckHit>,
    screen_pos: POINT,
    win_size: (i32, i32),
    current_work_area: RECT,
    rows_top: i32,
    row_h: i32,
    last_taskbar_key: Option<(usize, i32, u32, bool, bool, Vec<u32>)>,
    menu_open: bool,
}

thread_local! {
    static APP: RefCell<DockApp> = RefCell::new(DockApp {
        hwnd: null_mut(),
        taskbar_widget: null_mut(),
        taskbar_size: (0, 0),
        taskbar_hovered: false,
        taskbar_tracking: false,
        taskbar_created_msg: 0,
        dpi: 96,
        light: false,
        edge: DockEdge::Taskbar,
        hidden: false,
        notes: Vec::new(),
        deck_hovered: false,
        tracking_mouse: false,
        anim_progress: 0.0,
        hover_start: None,
        last_leave: None,
        last_tick: Instant::now(),
        hovered_note_id: None,
        hovered_header_btn: None,
        scroll_offset: 0,
        dragging_note_id: None,
        drag_current_y: 0,
        hits: Vec::new(),
        screen_pos: POINT { x: 0, y: 0 },
        win_size: (24, 120),
        current_work_area: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
        rows_top: 42,
        row_h: 58,
        last_taskbar_key: None,
        menu_open: false,
    });
}

fn with_app<R>(f: impl FnOnce(&mut DockApp) -> R) -> R {
    APP.with(|a| f(&mut a.borrow_mut()))
}

#[cfg_attr(not(feature = "self-update"), allow(dead_code))]
pub fn release_instance_mutex() {
    let h = INSTANCE_MUTEX.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe {
            CloseHandle(h as HANDLE);
        }
    }
}

pub fn refresh_notes() {
    unsafe {
        let fresh = notes::list_active();
        let hwnd = with_app(|a| {
            a.notes = fresh;
            if a.scroll_offset > a.notes.len().saturating_sub(MAX_VISIBLE_CARDS) {
                a.scroll_offset = a.notes.len().saturating_sub(MAX_VISIBLE_CARDS);
            }
            a.hwnd
        });
        if !hwnd.is_null() {
            redraw_all();
        }
    }
}

pub fn run() {
    unsafe {
        let mutex_name = wide(r"Local\DockNotesSingleInstance");
        let is_restarting = std::env::args().any(|a| a == "--restarting");
        let mut acquired = false;
        let attempts = if is_restarting { 40 } else { 1 };
        for _ in 0..attempts {
            let h = CreateMutexW(null(), 0, mutex_name.as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                INSTANCE_MUTEX.store(h as usize, Ordering::SeqCst);
                acquired = true;
                break;
            }
            if !h.is_null() {
                CloseHandle(h);
            }
            if is_restarting {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if !acquired {
            init_com();
            let tr = t();
            let _ = notify::show(tr.already_running_title, tr.already_running_body);
            return;
        }

        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        render::init_fonts();
        settings::ensure_autostart();
        settings::register_app_id();
        #[cfg(feature = "self-update")]
        updater::clean_old_binary();
        diag::start();
        notes::init();
        notes::sync_all_to_folder();

        if !settings::welcomed() {
            std::thread::spawn(|| {
                init_com();
                let tr = t();
                if notify::show(tr.welcome_title, tr.welcome_body).is_ok() {
                    settings::set_welcomed();
                }
            });
        }

        let hinst = GetModuleHandleW(null());
        for (name, proc_) in [
            (
                DOCK_CLASS,
                dock_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            ),
            (
                TASKBAR_WIDGET_CLASS,
                taskbar_widget_proc
                    as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            ),
        ] {
            let cname = wide(name);
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(proc_),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: LoadIconW(hinst, std::ptr::without_provenance::<u16>(1)),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cname.as_ptr(),
            };
            RegisterClassW(&wc);
        }
        editor::register_classes();

        let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        let dock_class = wide(DOCK_CLASS);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            dock_class.as_ptr(),
            wide("DockNotes").as_ptr(),
            WS_POPUP,
            0,
            0,
            24,
            140,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let dpi = GetDpiForWindow(hwnd).max(96);
        let work_area = query_target_work_area();
        let active_notes = notes::list_active();
    #[cfg(feature = "taskbar-inject")]
    let edge = settings::dock_edge();
    #[cfg(not(feature = "taskbar-inject"))]
    let edge = match settings::dock_edge() {
        DockEdge::Taskbar => DockEdge::Right,
        other => other,
    };

        with_app(|a| {
            a.hwnd = hwnd;
            a.taskbar_created_msg = taskbar_created;
            a.dpi = dpi;
            a.light = settings::light_theme();
            a.edge = edge;
            a.notes = active_notes;
            a.current_work_area = work_area;
        });

        add_tray_icon(hwnd);
        register_global_hotkeys(hwnd);
        ensure_taskbar_widget();
        redraw_all();
        SetTimer(hwnd, TIMER_MONITOR, 500, None);
        trim_working_set();

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_KEYDOWN
                && msg.wParam == 0x1B // VK_ESCAPE
                && editor::handle_escape_if_focused()
            {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(hwnd);
        unregister_global_hotkeys(hwnd);
    }
}

unsafe fn find_tray() -> HWND {
    FindWindowW(wide("Shell_TrayWnd").as_ptr(), null())
}

#[cfg(not(feature = "taskbar-inject"))]
unsafe fn ensure_taskbar_widget() {}

#[cfg(feature = "taskbar-inject")]
unsafe fn ensure_taskbar_widget() {
    let (edge, hidden, existing) = with_app(|a| (a.edge, a.hidden, a.taskbar_widget));
    if edge != DockEdge::Taskbar || hidden {
        if !existing.is_null() && IsWindow(existing) != 0 {
            ShowWindow(existing, SW_HIDE);
        }
        return;
    }
    if !existing.is_null() && IsWindow(existing) != 0 {
        return;
    }
    let tray = find_tray();
    if tray.is_null() {
        return;
    }
    let class = wide(TASKBAR_WIDGET_CLASS);
    let w = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class.as_ptr(),
        null(),
        WS_CHILD | WS_CLIPSIBLINGS,
        0,
        0,
        1,
        1,
        tray,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
    if ex & WS_EX_LAYOUTRTL != 0 {
        SetWindowLongW(w, GWL_EXSTYLE, (ex & !WS_EX_LAYOUTRTL) as i32);
    }
    with_app(|a| {
        a.taskbar_widget = w;
        a.taskbar_size = (0, 0);
    });
}

/// Renders and positions the taskbar widget inside `Shell_TrayWnd`, automatically avoiding overlap
/// with `TrayNotifyWnd`, `TaskbarAudioWidget`, and `TaskbarBatteryWidget`.
unsafe fn redraw_and_place_taskbar_widget() {
    ensure_taskbar_widget();
    let (w, edge, hidden, light, hovered) = with_app(|a| {
        (
            a.taskbar_widget,
            a.edge,
            a.hidden,
            a.light,
            a.taskbar_hovered || a.anim_progress > 0.05,
        )
    });
    if edge != DockEdge::Taskbar || hidden || w.is_null() || IsWindow(w) == 0 {
        return;
    }
    let tray = find_tray();
    if tray.is_null() {
        return;
    }
    let mut tr: RECT = zeroed();
    GetWindowRect(tray, &mut tr);
    let tray_h = (tr.bottom - tr.top).max(32);
    let dpi = GetDpiForWindow(tray).max(96);

    let size = with_app(|a| {
        a.dpi = dpi;
        let colors: Vec<u32> = a
            .notes
            .iter()
            .take(5)
            .map(|n| n.color.accent_rgb())
            .collect();
        let key = (a.notes.len(), tray_h, dpi, light, hovered, colors);
        if a.last_taskbar_key.as_ref() != Some(&key) || a.taskbar_size.0 == 0 {
            let sz = render::draw_taskbar_widget(w, &a.notes, dpi, tray_h, light, hovered);
            a.taskbar_size = sz;
            a.last_taskbar_key = Some(key);
        }
        a.taskbar_size
    });

    let (width, height) = size;
    let mut nr: RECT = zeroed();
    let notify = FindWindowExW(tray, null_mut(), wide("TrayNotifyWnd").as_ptr(), null());
    let has_notify = !notify.is_null() && GetWindowRect(notify, &mut nr) != 0 && nr.right > nr.left;

    let margin = 4 * dpi as i32 / 96;
    let rtl = GetWindowLongW(tray, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL != 0;
    let client_left = |r: &RECT| if rtl { tr.right - r.right } else { r.left - tr.left };

    let mut edge_x = if has_notify {
        client_left(&nr)
    } else {
        tr.right - tr.left
    };

    // Sit neatly to the left of TaskbarAudioWidget and TaskbarBatteryWidget if either is running!
    for sibling_class in ["TaskbarAudioWidget", "TaskbarBatteryWidget"] {
        let sib = FindWindowExW(tray, null_mut(), wide(sibling_class).as_ptr(), null());
        let mut sr: RECT = zeroed();
        if !sib.is_null()
            && IsWindowVisible(sib) != 0
            && GetWindowRect(sib, &mut sr) != 0
            && sr.right > sr.left
        {
            let sib_left = client_left(&sr);
            if sib_left > 0 && sib_left < edge_x {
                edge_x = sib_left;
            }
        }
    }

    let x = (edge_x - width - margin).max(0);
    let y = 0;

    let mut cur: RECT = zeroed();
    GetWindowRect(w, &mut cur);
    let moved = client_left(&cur) != x
        || cur.top - tr.top != y
        || cur.right - cur.left != width
        || cur.bottom - cur.top != height;
    let on_top = GetWindow(tray, GW_CHILD) == w;
    if moved || !on_top || IsWindowVisible(w) == 0 {
        SetWindowPos(
            w,
            HWND_TOP,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

unsafe fn redraw_all() {
    redraw_and_place_taskbar_widget();
    redraw_dock();
}

unsafe fn register_global_hotkeys(hwnd: HWND) {
    let mods = MOD_WIN | MOD_SHIFT | MOD_NOREPEAT;
    let _ = RegisterHotKey(hwnd, HOTKEY_NEW_NOTE, mods, b'N' as u32);
    let _ = RegisterHotKey(hwnd, HOTKEY_TOGGLE_DOCK, mods, b'D' as u32);
    let _ = RegisterHotKey(hwnd, HOTKEY_SEARCH, mods, b'F' as u32);
}

unsafe fn unregister_global_hotkeys(hwnd: HWND) {
    let _ = UnregisterHotKey(hwnd, HOTKEY_NEW_NOTE);
    let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_DOCK);
    let _ = UnregisterHotKey(hwnd, HOTKEY_SEARCH);
}

unsafe fn add_tray_icon(hwnd: HWND) {
    let hinst = GetModuleHandleW(null());
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = LoadIconW(hinst, std::ptr::without_provenance::<u16>(1));
    if nid.hIcon.is_null() {
        nid.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
    }
    let tip = wide("DockNotes (Win+Shift+N)");
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn query_target_work_area() -> RECT {
    let mut pt: POINT = zeroed();
    let flag = if settings::multi_monitor_follow() {
        GetCursorPos(&mut pt);
        MONITOR_DEFAULTTONEAREST
    } else {
        MONITOR_DEFAULTTOPRIMARY
    };
    let hmon = MonitorFromPoint(pt, flag);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(hmon, &mut mi) != 0 {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        }
    }
}

unsafe fn redraw_dock() {
    let (hwnd, hidden, edge, anim, menu_open) =
        with_app(|a| (a.hwnd, a.hidden, a.edge, a.anim_progress, a.menu_open));
    if hwnd.is_null() {
        return;
    }
    if menu_open {
        // Never hide or reposition the menu owner window while TrackPopupMenu is open,
        // otherwise Win32 immediately cancels the context menu.
        return;
    }
    if hidden || (edge == DockEdge::Taskbar && anim <= 0.01) {
        ShowWindow(hwnd, SW_HIDE);
        return;
    }
    if IsWindowVisible(hwnd) == 0 {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }

    with_app(|a| {
        a.dpi = GetDpiForWindow(hwnd).max(96);
        let (win_w, win_h) = render::compute_dock_window_size(
            a.notes.len(),
            a.dpi,
            a.anim_progress,
            a.edge,
        );
        let wa = a.current_work_area;
        let s = |v: i32| v * a.dpi as i32 / 96;

        let (x, y) = match a.edge {
            DockEdge::Taskbar => {
                let mut tb_rc: RECT = zeroed();
                if !a.taskbar_widget.is_null()
                    && IsWindow(a.taskbar_widget) != 0
                    && GetWindowRect(a.taskbar_widget, &mut tb_rc) != 0
                {
                    let cx = (tb_rc.left + tb_rc.right) / 2;
                    let px = (cx - win_w / 2).clamp(wa.left + s(8), (wa.right - win_w - s(8)).max(wa.left));
                    let py = if tb_rc.top > (wa.top + wa.bottom) / 2 {
                        tb_rc.top - win_h - s(6)
                    } else {
                        tb_rc.bottom + s(6)
                    };
                    (px, py)
                } else {
                    (wa.right - win_w - s(16), wa.bottom - win_h - s(12))
                }
            }
            DockEdge::Right => (
                wa.right - win_w,
                wa.top + ((wa.bottom - wa.top) - win_h) / 2,
            ),
            DockEdge::Left => (
                wa.left,
                wa.top + ((wa.bottom - wa.top) - win_h) / 2,
            ),
        };
        a.screen_pos = POINT { x, y };
        a.win_size = (win_w, win_h);

        let elapsed_ms = a
            .hover_start
            .map(|t0| t0.elapsed().as_secs_f32() * 1000.0)
            .unwrap_or(0.0);

        let inp = DeckRenderInput {
            notes: &a.notes,
            dpi: a.dpi,
            light: a.light,
            edge: a.edge,
            anim_progress: a.anim_progress,
            hover_elapsed_ms: elapsed_ms,
            hovered_note_id: a.hovered_note_id,
            hovered_header_btn: a.hovered_header_btn,
            scroll_offset: a.scroll_offset,
            dragging_note_id: a.dragging_note_id,
            drag_current_y: a.drag_current_y,
        };
        let out = render::draw_dock(hwnd, a.screen_pos, &inp);
        a.hits = out.hits;
        a.rows_top = out.rows_top;
        a.row_h = out.row_h;
    });
}

fn trim_working_set() {
    unsafe {
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

unsafe fn update_hover_state() {
    let hwnd = with_app(|a| {
        if a.menu_open {
            return null_mut();
        }
        let active = a.deck_hovered || a.taskbar_hovered || a.dragging_note_id.is_some();
        if active {
            a.last_leave = None;
            if a.hover_start.is_none() {
                a.hover_start = Some(Instant::now());
            }
        } else if a.last_leave.is_none() {
            a.last_leave = Some(Instant::now());
        }
        a.last_tick = Instant::now();
        a.hwnd
    });
    if !hwnd.is_null() {
        SetTimer(hwnd, TIMER_ANIM, 16, None);
    }
}

unsafe fn tick_animation(hwnd: HWND) {
    if with_app(|a| a.menu_open) {
        KillTimer(hwnd, TIMER_ANIM);
        return;
    }
    let mut stop_timer = false;
    with_app(|a| {
        let now = Instant::now();
        let dt = now.duration_since(a.last_tick).as_secs_f32().min(0.1);
        a.last_tick = now;

        let active = a.deck_hovered || a.taskbar_hovered || a.dragging_note_id.is_some();
        // Grace period (140ms) when moving the cursor across the 6px gap between taskbar widget and deck flyout
        let within_grace = !active
            && a.last_leave
                .is_some_and(|t0| t0.elapsed() < Duration::from_millis(140));

        if active || within_grace {
            a.anim_progress = (a.anim_progress + dt * 6.5).min(1.0);
            let total_stagger_ms =
                (a.notes.len().min(MAX_VISIBLE_CARDS) as f32) * render::STAGGER_MS
                    + render::CARD_ANIM_MS
                    + 50.0;
            let elapsed = a
                .hover_start
                .map(|t0| t0.elapsed().as_secs_f32() * 1000.0)
                .unwrap_or(total_stagger_ms);
            if active && a.anim_progress >= 1.0 && elapsed >= total_stagger_ms {
                stop_timer = true;
            }
        } else {
            a.anim_progress = (a.anim_progress - dt * 6.0).max(0.0);
            if a.anim_progress <= 0.0 {
                a.hover_start = None;
                a.last_leave = None;
                a.hovered_note_id = None;
                a.hovered_header_btn = None;
                stop_timer = true;
            }
        }
    });

    redraw_all();
    if stop_timer {
        KillTimer(hwnd, TIMER_ANIM);
        trim_working_set();
    }
}

unsafe fn current_anchor_rect() -> RECT {
    with_app(|a| {
        if a.edge == DockEdge::Taskbar && a.anim_progress <= 0.05 && !a.taskbar_widget.is_null() {
            let mut rc: RECT = zeroed();
            if GetWindowRect(a.taskbar_widget, &mut rc) != 0 {
                return rc;
            }
        }
        RECT {
            left: a.screen_pos.x,
            top: a.screen_pos.y,
            right: a.screen_pos.x + a.win_size.0,
            bottom: a.screen_pos.y + a.win_size.1,
        }
    })
}

unsafe fn collapse_deck_immediately() {
    let hwnd = with_app(|a| {
        a.deck_hovered = false;
        a.taskbar_hovered = false;
        a.tracking_mouse = false;
        a.taskbar_tracking = false;
        a.anim_progress = 0.0;
        a.hover_start = None;
        a.last_leave = None;
        a.hovered_note_id = None;
        a.hovered_header_btn = None;
        a.dragging_note_id = None;
        a.hwnd
    });
    if !hwnd.is_null() {
        KillTimer(hwnd, TIMER_ANIM);
    }
    redraw_all();
}

unsafe fn create_and_open_new_note() {
    let (rc, edge, light) = (
        current_anchor_rect(),
        with_app(|a| a.edge),
        with_app(|a| a.light),
    );
    let note = notes::create_note(None);
    refresh_notes();
    collapse_deck_immediately();
    editor::open_note(note.id, rc, edge, light);
}

unsafe extern "system" fn taskbar_widget_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_MOUSEMOVE => {
            let need_track = with_app(|a| {
                a.taskbar_hovered = true;
                if !a.taskbar_tracking {
                    a.taskbar_tracking = true;
                    true
                } else {
                    false
                }
            });
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
            }
            update_hover_state();
            0
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.taskbar_tracking = false;
                a.taskbar_hovered = false;
            });
            update_hover_state();
            0
        }
        WM_LBUTTONUP => {
            // Left-click on taskbar widget toggles the fan-out deck or creates a note if empty
            let is_empty = with_app(|a| a.notes.is_empty());
            if is_empty {
                create_and_open_new_note();
            } else {
                with_app(|a| {
                    a.taskbar_hovered = true;
                });
                update_hover_state();
            }
            0
        }
        WM_MBUTTONUP => {
            // Middle-click on taskbar widget creates a quick note immediately!
            create_and_open_new_note();
            0
        }
        WM_RBUTTONUP => {
            let main_hwnd = with_app(|a| a.hwnd);
            show_context_menu(main_hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn dock_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_created = with_app(|a| a.taskbar_created_msg);
    if taskbar_created != 0 && msg == taskbar_created {
        with_app(|a| a.taskbar_widget = null_mut());
        redraw_all();
        return 0;
    }

    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_HOTKEY => {
            let id = wparam as i32;
            match id {
                HOTKEY_NEW_NOTE => {
                    create_and_open_new_note();
                }
                HOTKEY_TOGGLE_DOCK => {
                    toggle_hide_dock(hwnd);
                }
                HOTKEY_SEARCH => {
                    let (rc, edge, light) = (
                        current_anchor_rect(),
                        with_app(|a| a.edge),
                        with_app(|a| a.light),
                    );
                    editor::toggle_search_drawer(rc, edge, light);
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            match wparam {
                TIMER_ANIM => tick_animation(hwnd),
                TIMER_MONITOR => {
                    if with_app(|a| a.menu_open) {
                        return 0;
                    }
                    let new_light = settings::light_theme();
                    let new_wa = query_target_work_area();
                    let changed = with_app(|a| {
                        let mut ch = false;
                        if a.light != new_light {
                            a.light = new_light;
                            ch = true;
                        }
                        if a.anim_progress <= 0.01
                            && !editor::is_any_popup_active()
                            && (a.current_work_area.left != new_wa.left
                                || a.current_work_area.top != new_wa.top
                                || a.current_work_area.right != new_wa.right
                                || a.current_work_area.bottom != new_wa.bottom)
                        {
                            a.current_work_area = new_wa;
                            ch = true;
                        }
                        ch
                    });
                    redraw_and_place_taskbar_widget();
                    if changed {
                        redraw_dock();
                    }
                }
                _ => {}
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;

            let need_track = with_app(|a| {
                a.deck_hovered = true;
                if !a.tracking_mouse {
                    a.tracking_mouse = true;
                    true
                } else {
                    false
                }
            });
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
            }

            update_hover_state();

            let mut need_redraw = false;
            let mut reorder_pair: Option<Vec<i64>> = None;

            with_app(|a| {
                if let Some(drag_id) = a.dragging_note_id {
                    a.drag_current_y = y;
                    need_redraw = true;

                    let cards_top = a.rows_top;
                    let card_step = a.row_h.max(1);
                    let vis_slot = ((y - cards_top) / card_step)
                        .clamp(0, (a.notes.len().saturating_sub(1)) as i32)
                        as usize;
                    let target_idx =
                        (a.scroll_offset + vis_slot).min(a.notes.len().saturating_sub(1));
                    if let Some(curr_idx) = a.notes.iter().position(|n| n.id == drag_id) {
                        if curr_idx != target_idx {
                            let item = a.notes.remove(curr_idx);
                            a.notes.insert(target_idx, item);
                            reorder_pair = Some(a.notes.iter().map(|n| n.id).collect());
                        }
                    }
                    return;
                }

                let mut new_hov_note = None;
                let mut new_hov_btn = None;
                let pt_in = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;

                for h in &a.hits {
                    match *h {
                        DeckHit::NewNoteButton(r) if pt_in(r) => {
                            new_hov_btn = Some(1);
                        }
                        DeckHit::SearchButton(r) if pt_in(r) => {
                            new_hov_btn = Some(2);
                        }
                        DeckHit::NoteCard {
                            note_id, card_rect, ..
                        } if pt_in(card_rect) => {
                            new_hov_note = Some(note_id);
                        }
                        _ => {}
                    }
                }
                if new_hov_note != a.hovered_note_id || new_hov_btn != a.hovered_header_btn {
                    a.hovered_note_id = new_hov_note;
                    a.hovered_header_btn = new_hov_btn;
                    need_redraw = true;
                }
            });

            if let Some(ordered_ids) = reorder_pair {
                notes::reorder_active(&ordered_ids);
                redraw_and_place_taskbar_widget();
            }
            if need_redraw {
                redraw_dock();
            }
            0
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                a.tracking_mouse = false;
                a.deck_hovered = false;
                a.hovered_note_id = None;
                a.hovered_header_btn = None;
            });
            update_hover_state();
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            let scrolled = with_app(|a| {
                if a.notes.len() <= MAX_VISIBLE_CARDS {
                    return false;
                }
                let max_off = a.notes.len() - MAX_VISIBLE_CARDS;
                let old = a.scroll_offset;
                if delta < 0 {
                    a.scroll_offset = (a.scroll_offset + 1).min(max_off);
                } else if delta > 0 {
                    a.scroll_offset = a.scroll_offset.saturating_sub(1);
                }
                a.scroll_offset != old
            });
            if scrolled {
                redraw_dock();
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let pt_in = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;

            enum ClickAct {
                NewNote,
                OpenSearch,
                StartDrag(i64, i32),
                TogglePin(i64),
                ArchiveNote(i64),
                OpenNote(i64),
                ExpandPill,
            }

            let act = with_app(|a| {
                if a.anim_progress < 0.35 {
                    return Some(ClickAct::ExpandPill);
                }
                for h in &a.hits {
                    match *h {
                        DeckHit::NewNoteButton(r) if pt_in(r) => return Some(ClickAct::NewNote),
                        DeckHit::SearchButton(r) if pt_in(r) => return Some(ClickAct::OpenSearch),
                        DeckHit::NoteCard {
                            note_id,
                            card_rect,
                            grip_rect,
                            pin_rect,
                            archive_rect,
                        } if pt_in(card_rect) => {
                            if pt_in(grip_rect) {
                                return Some(ClickAct::StartDrag(note_id, y));
                            }
                            if pt_in(pin_rect) {
                                return Some(ClickAct::TogglePin(note_id));
                            }
                            if pt_in(archive_rect) {
                                return Some(ClickAct::ArchiveNote(note_id));
                            }
                            return Some(ClickAct::OpenNote(note_id));
                        }
                        _ => {}
                    }
                }
                if a.notes.is_empty() {
                    return Some(ClickAct::NewNote);
                }
                None
            });

            if let Some(action) = act {
                match action {
                    ClickAct::ExpandPill => {
                        with_app(|a| a.deck_hovered = true);
                        update_hover_state();
                    }
                    ClickAct::NewNote => {
                        create_and_open_new_note();
                    }
                    ClickAct::OpenSearch => {
                        let (rc, edge, light) = (
                            current_anchor_rect(),
                            with_app(|a| a.edge),
                            with_app(|a| a.light),
                        );
                        collapse_deck_immediately();
                        editor::toggle_search_drawer(rc, edge, light);
                    }
                    ClickAct::StartDrag(note_id, start_y) => {
                        with_app(|a| {
                            a.dragging_note_id = Some(note_id);
                            a.drag_current_y = start_y;
                        });
                        SetCapture(hwnd);
                        redraw_dock();
                    }
                    ClickAct::TogglePin(note_id) => {
                        if let Some(n) = notes::get_note(note_id) {
                            notes::set_pinned(note_id, !n.pinned);
                            refresh_notes();
                        }
                    }
                    ClickAct::ArchiveNote(note_id) => {
                        notes::set_archived(note_id, true);
                        refresh_notes();
                        editor::refresh_search_if_visible();
                    }
                    ClickAct::OpenNote(note_id) => {
                        let (rc, edge, light) = (
                            current_anchor_rect(),
                            with_app(|a| a.edge),
                            with_app(|a| a.light),
                        );
                        collapse_deck_immediately();
                        editor::open_note(note_id, rc, edge, light);
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let was_dragging = with_app(|a| a.dragging_note_id.take().is_some());
            if was_dragging {
                ReleaseCapture();
                redraw_dock();
            }
            0
        }
        WM_RBUTTONUP => {
            show_context_menu(hwnd);
            0
        }
        WM_TRAYICON => {
            let event = (lparam & 0xFFFF) as u32;
            match event {
                WM_LBUTTONUP => {
                    let was_hidden = with_app(|a| a.hidden);
                    if was_hidden {
                        toggle_hide_dock(hwnd);
                    } else {
                        let (rc, edge, light) = (
                            current_anchor_rect(),
                            with_app(|a| a.edge),
                            with_app(|a| a.light),
                        );
                        editor::toggle_search_drawer(rc, edge, light);
                    }
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    show_context_menu(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            let new_light = settings::light_theme();
            let new_wa = query_target_work_area();
            with_app(|a| {
                a.light = new_light;
                a.current_work_area = new_wa;
                a.last_taskbar_key = None;
            });
            redraw_all();
            0
        }
        WM_DESTROY => {
            let tb_w = with_app(|a| a.taskbar_widget);
            if !tb_w.is_null() && IsWindow(tb_w) != 0 {
                DestroyWindow(tb_w);
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn toggle_hide_dock(hwnd: HWND) {
    let now_hidden = with_app(|a| {
        a.hidden = !a.hidden;
        a.hidden
    });
    if now_hidden {
        ShowWindow(hwnd, SW_HIDE);
        let tb = with_app(|a| a.taskbar_widget);
        if !tb.is_null() && IsWindow(tb) != 0 {
            ShowWindow(tb, SW_HIDE);
        }
        let tr = t();
        let _ = notify::show(tr.dock_hidden_title, tr.dock_hidden_body);
    } else {
        redraw_all();
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    if with_app(|a| a.menu_open) {
        return;
    }
    with_app(|a| {
        a.menu_open = true;
        a.taskbar_hovered = false;
        a.deck_hovered = false;
        a.taskbar_tracking = false;
        a.tracking_mouse = false;
        a.last_leave = None;
    });
    KillTimer(hwnd, TIMER_ANIM);

    let tr = t();
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    AppendMenuW(
        menu,
        MF_STRING,
        CMD_NEW_NOTE,
        wide(&format!("{} (Win+Shift+N)", tr.new_note)).as_ptr(),
    );
    AppendMenuW(
        menu,
        MF_STRING,
        CMD_SEARCH_ARCHIVE,
        wide(tr.search_archive_menu).as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, null());

    // Position submenu (Taskbar default + Right edge + Left edge)
    let edge_menu = CreatePopupMenu();
    let curr_edge = settings::dock_edge();
    #[cfg(feature = "taskbar-inject")]
    AppendMenuW(
        edge_menu,
        MF_STRING
            | if curr_edge == DockEdge::Taskbar {
                MF_CHECKED
            } else {
                0
            },
        CMD_EDGE_TASKBAR,
        wide(tr.edge_taskbar).as_ptr(),
    );
    AppendMenuW(
        edge_menu,
        MF_STRING | if curr_edge == DockEdge::Right { MF_CHECKED } else { 0 },
        CMD_EDGE_RIGHT,
        wide(tr.edge_right).as_ptr(),
    );
    AppendMenuW(
        edge_menu,
        MF_STRING | if curr_edge == DockEdge::Left { MF_CHECKED } else { 0 },
        CMD_EDGE_LEFT,
        wide(tr.edge_left).as_ptr(),
    );
    AppendMenuW(
        menu,
        MF_POPUP,
        edge_menu as usize,
        wide(tr.edge_position_menu).as_ptr(),
    );

    // Multi-monitor submenu
    let mon_menu = CreatePopupMenu();
    let follow_all = settings::multi_monitor_follow();
    AppendMenuW(
        mon_menu,
        MF_STRING | if !follow_all { MF_CHECKED } else { 0 },
        CMD_MON_PRIMARY,
        wide(tr.monitor_primary).as_ptr(),
    );
    AppendMenuW(
        mon_menu,
        MF_STRING | if follow_all { MF_CHECKED } else { 0 },
        CMD_MON_ALL,
        wide(tr.monitor_all).as_ptr(),
    );
    AppendMenuW(
        menu,
        MF_POPUP,
        mon_menu as usize,
        wide(tr.monitor_menu).as_ptr(),
    );

    // Export submenu
    let exp_menu = CreatePopupMenu();
    AppendMenuW(
        exp_menu,
        MF_STRING,
        CMD_EXPORT_MD,
        wide(tr.export_markdown).as_ptr(),
    );
    AppendMenuW(
        exp_menu,
        MF_STRING,
        CMD_EXPORT_TXT,
        wide(tr.export_text).as_ptr(),
    );
    AppendMenuW(
        exp_menu,
        MF_STRING,
        CMD_EXPORT_JSON,
        wide(tr.export_json_bundle).as_ptr(),
    );
    AppendMenuW(
        menu,
        MF_POPUP,
        exp_menu as usize,
        wide(tr.export_menu).as_ptr(),
    );

    // Sync folder submenu
    let sync_menu = CreatePopupMenu();
    let sync_active = settings::sync_folder().is_some();
    AppendMenuW(
        sync_menu,
        MF_STRING | if sync_active { MF_CHECKED } else { 0 },
        CMD_SYNC_ENABLE,
        wide(tr.sync_enable_default).as_ptr(),
    );
    if sync_active {
        AppendMenuW(
            sync_menu,
            MF_STRING,
            CMD_SYNC_OPEN,
            wide(tr.sync_open_folder).as_ptr(),
        );
        AppendMenuW(
            sync_menu,
            MF_STRING,
            CMD_SYNC_DISABLE,
            wide(tr.sync_disable).as_ptr(),
        );
    }
    AppendMenuW(
        menu,
        MF_POPUP,
        sync_menu as usize,
        wide(tr.sync_folder_menu).as_ptr(),
    );

    AppendMenuW(menu, MF_SEPARATOR, 0, null());

    let is_hidden = with_app(|a| a.hidden);
    AppendMenuW(
        menu,
        MF_STRING | if is_hidden { MF_CHECKED } else { 0 },
        CMD_TOGGLE_HIDE,
        wide(if is_hidden { tr.show_dock } else { tr.hide_dock }).as_ptr(),
    );

    #[cfg(not(feature = "store"))]
    AppendMenuW(
        menu,
        MF_STRING
            | if settings::autostart_enabled() {
                MF_CHECKED
            } else {
                0
            },
        CMD_AUTOSTART,
        wide(tr.start_with_windows).as_ptr(),
    );

    // Language submenu
    let lang_menu = CreatePopupMenu();
    let override_lang = settings::language_override();
    AppendMenuW(
        lang_menu,
        MF_STRING | if override_lang.is_none() { MF_CHECKED } else { 0 },
        CMD_LANG_AUTO,
        wide(tr.language_auto).as_ptr(),
    );
    AppendMenuW(lang_menu, MF_SEPARATOR, 0, null());
    for (idx, l) in Lang::ALL.iter().enumerate() {
        AppendMenuW(
            lang_menu,
            MF_STRING
                | if override_lang == Some(*l) {
                    MF_CHECKED
                } else {
                    0
                },
            CMD_LANG_BASE + idx,
            wide(l.label()).as_ptr(),
        );
    }
    AppendMenuW(
        menu,
        MF_POPUP,
        lang_menu as usize,
        wide(tr.language_menu).as_ptr(),
    );

    #[cfg(feature = "self-update")]
    AppendMenuW(
        menu,
        MF_STRING,
        CMD_CHECK_UPDATES,
        wide(tr.check_updates).as_ptr(),
    );
    AppendMenuW(
        menu,
        MF_STRING,
        CMD_COPY_DIAG,
        wide(tr.copy_diagnostics).as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, CMD_EXIT, wide(tr.exit).as_ptr());

    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    ) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    with_app(|a| {
        a.menu_open = false;
    });
    if cmd == 0 {
        update_hover_state();
        return;
    }

    match cmd {
        CMD_NEW_NOTE => create_and_open_new_note(),
        CMD_SEARCH_ARCHIVE => {
            let (rc, edge, light) = (
                current_anchor_rect(),
                with_app(|a| a.edge),
                with_app(|a| a.light),
            );
            editor::open_search_drawer(rc, edge, light);
        }
        CMD_EDGE_TASKBAR => {
            settings::set_dock_edge(DockEdge::Taskbar);
            with_app(|a| a.edge = DockEdge::Taskbar);
            redraw_all();
        }
        CMD_EDGE_RIGHT => {
            settings::set_dock_edge(DockEdge::Right);
            with_app(|a| {
                a.edge = DockEdge::Right;
                a.taskbar_hovered = false;
            });
            redraw_all();
        }
        CMD_EDGE_LEFT => {
            settings::set_dock_edge(DockEdge::Left);
            with_app(|a| {
                a.edge = DockEdge::Left;
                a.taskbar_hovered = false;
            });
            redraw_all();
        }
        CMD_MON_PRIMARY => {
            settings::set_multi_monitor_follow(false);
            let wa = query_target_work_area();
            with_app(|a| a.current_work_area = wa);
            redraw_all();
        }
        CMD_MON_ALL => {
            settings::set_multi_monitor_follow(true);
            let wa = query_target_work_area();
            with_app(|a| a.current_work_area = wa);
            redraw_all();
        }
        CMD_EXPORT_MD => run_export(ExportFormat::Markdown),
        CMD_EXPORT_TXT => run_export(ExportFormat::PlainText),
        CMD_EXPORT_JSON => run_export(ExportFormat::JsonBundle),
        CMD_SYNC_ENABLE => {
            if let Some(folder) = settings::default_sync_folder() {
                let s = folder.to_string_lossy().to_string();
                settings::set_sync_folder(Some(&s));
                notes::sync_all_to_folder();
                shell::open_local_folder(&folder);
            }
        }
        CMD_SYNC_OPEN => {
            if let Some(folder) = settings::sync_folder() {
                let _ = std::fs::create_dir_all(&folder);
                shell::open_local_folder(&folder);
            }
        }
        CMD_SYNC_DISABLE => {
            settings::set_sync_folder(None);
        }
        CMD_TOGGLE_HIDE => toggle_hide_dock(hwnd),
        CMD_AUTOSTART => {
            let next = !settings::autostart_enabled();
            settings::set_autostart(next);
        }
        CMD_LANG_AUTO => {
            settings::set_language_override(None);
            redraw_all();
        }
        c if (CMD_LANG_BASE..CMD_LANG_BASE + Lang::ALL.len()).contains(&c) => {
            let picked = Lang::ALL[c - CMD_LANG_BASE];
            settings::set_language_override(Some(picked));
            redraw_all();
        }
        CMD_CHECK_UPDATES => {
            #[cfg(feature = "self-update")]
            updater::check_in_background(true, || unsafe {
                PostQuitMessage(0);
            });
        }
        CMD_COPY_DIAG => {
            if let Some(rep) = diag::report() {
                editor::copy_to_clipboard(hwnd, &rep);
                let _ = notify::show(tr.diag_copied_title, tr.diag_copied_body);
            }
        }
        CMD_EXIT => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

unsafe fn run_export(fmt: ExportFormat) {
    let tr = t();
    if let Ok(path) = notes::export_all(fmt) {
        let body = format!("{}\n{}", tr.export_done_body, path.display());
        let _ = notify::show(tr.export_done_title, &body);
        if let Some(parent) = path.parent() {
            shell::open_local_folder(parent);
        }
    }
}

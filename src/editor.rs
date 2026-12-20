//! Borderless Note Editor Window & Search/Archive Drawer:
//! 1. **Note Editor (`DockNotesEditor`)**:
//!    - Rounded Windows 11 borderless window (`DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`)
//!    - Custom header with colored accent stripe, draggable title bar, Color Palette popup (`palette`),
//!      Always-on-top Pin (`pin`/`pin-off`), Copy to clipboard (`copy`), Archive (`archive`/`archive-restore`),
//!      Delete (`trash-2`), and Close (`x`).
//!    - Quick formatting toolbar (`bold`, `italic`, `list-todo`) + AES-256-GCM status badge (`lock`).
//!    - Native Win32 multiline `EDIT` controls styled with **Geist** fonts for instant responsiveness,
//!      full IME/clipboard/undo support, and automatic encrypted SQLite persistence on every edit (`EN_CHANGE`).
//! 2. **Search & Archive Drawer (`DockNotesSearch`)**:
//!    - Live search input filtering active and archived notes in real time.
//!    - Filter tabs (`All`, `Active`, `Archived`) + one-click restore/archive or open note.

use crate::i18n::t;
use crate::notes::{self, Note, NoteColor, SearchFilter};
use crate::render::{self, Canvas, FontStyle, Icon, Palette};
use crate::settings::DockEdge;
use crate::wide;
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const EDITOR_CLASS: &str = "DockNotesEditorWnd";
const SEARCH_CLASS: &str = "DockNotesSearchWnd";

const IDC_TITLE_EDIT: usize = 201;
const IDC_BODY_EDIT: usize = 202;
const IDC_SEARCH_EDIT: usize = 301;

const TIMER_AUTOSAVE: usize = 10;
const TIMER_COPIED_FLASH: usize = 11;
const MAX_SEARCH_VISIBLE: usize = 5;

const EN_CHANGE_CODE: u16 = 0x0300;
const EM_GETSEL_MSG: u32 = 0x00B0;
const EM_REPLACESEL_MSG: u32 = 0x00C2;
const EM_SETCUEBANNER_MSG: u32 = 0x1501;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EditorBtn {
    Palette,
    Pin,
    Copy,
    Archive,
    Delete,
    Close,
    FmtBold,
    FmtItalic,
    FmtTodo,
    ColorDot(NoteColor),
}

struct EditorState {
    hwnd: HWND,
    title_edit: HWND,
    body_edit: HWND,
    font_title: HFONT,
    font_body: HFONT,
    bg_brush: HBRUSH,
    dpi: u32,
    light: bool,
    note: Option<Note>,
    palette_open: bool,
    hovered_btn: Option<EditorBtn>,
    btn_rects: Vec<(EditorBtn, RECT)>,
    suppress_change: bool,
    dirty: bool,
    copied_flash_ticks: u8,
}

struct SearchRowHit {
    note_id: i64,
    archived: bool,
    row_rect: RECT,
    action_rect: RECT,
    delete_rect: RECT,
}

struct SearchState {
    hwnd: HWND,
    search_edit: HWND,
    font_input: HFONT,
    bg_brush: HBRUSH,
    dpi: u32,
    light: bool,
    query: String,
    filter: SearchFilter,
    all_notes: Vec<Note>,
    results: Vec<Note>,
    scroll_offset: usize,
    tab_rects: [(SearchFilter, RECT); 3],
    close_rect: RECT,
    row_hits: Vec<SearchRowHit>,
    hovered_row: Option<i64>,
}

thread_local! {
    static EDITOR: RefCell<EditorState> = const { RefCell::new(EditorState {
        hwnd: null_mut(),
        title_edit: null_mut(),
        body_edit: null_mut(),
        font_title: null_mut(),
        font_body: null_mut(),
        bg_brush: null_mut(),
        dpi: 96,
        light: false,
        note: None,
        palette_open: false,
        hovered_btn: None,
        btn_rects: Vec::new(),
        suppress_change: false,
        dirty: false,
        copied_flash_ticks: 0,
    }) };

    static SEARCH: RefCell<SearchState> = const { RefCell::new(SearchState {
        hwnd: null_mut(),
        search_edit: null_mut(),
        font_input: null_mut(),
        bg_brush: null_mut(),
        dpi: 96,
        light: false,
        query: String::new(),
        filter: SearchFilter::All,
        all_notes: Vec::new(),
        results: Vec::new(),
        scroll_offset: 0,
        tab_rects: [
            (SearchFilter::All, RECT { left: 0, top: 0, right: 0, bottom: 0 }),
            (SearchFilter::Active, RECT { left: 0, top: 0, right: 0, bottom: 0 }),
            (SearchFilter::Archived, RECT { left: 0, top: 0, right: 0, bottom: 0 }),
        ],
        close_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        row_hits: Vec::new(),
        hovered_row: None,
    }) };
}

fn with_editor<R>(f: impl FnOnce(&mut EditorState) -> R) -> R {
    EDITOR.with(|e| f(&mut e.borrow_mut()))
}

fn try_with_editor<R>(f: impl FnOnce(&mut EditorState) -> R) -> Option<R> {
    EDITOR.with(|e| e.try_borrow_mut().ok().map(|mut g| f(&mut g)))
}

fn with_search<R>(f: impl FnOnce(&mut SearchState) -> R) -> R {
    SEARCH.with(|s| f(&mut s.borrow_mut()))
}

fn try_with_search<R>(f: impl FnOnce(&mut SearchState) -> R) -> Option<R> {
    SEARCH.with(|s| s.try_borrow_mut().ok().map(|mut g| f(&mut g)))
}

pub unsafe fn register_classes() {
    let hinst = GetModuleHandleW(null());
    for (name, proc_) in [
        (
            EDITOR_CLASS,
            editor_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        ),
        (
            SEARCH_CLASS,
            search_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        ),
    ] {
        let cname = wide(name);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc_),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cname.as_ptr(),
        };
        RegisterClassW(&wc);
    }
}

pub unsafe fn is_any_popup_active() -> bool {
    let ed_hwnd = with_editor(|e| e.hwnd);
    let sr_hwnd = with_search(|s| s.hwnd);
    let fg = GetForegroundWindow();
    !fg.is_null() && (fg == ed_hwnd || fg == sr_hwnd)
}

/// Closes the focused Editor or Search popup when the user presses Escape (including inside child EDITs).
pub unsafe fn handle_escape_if_focused() -> bool {
    let fg = GetForegroundWindow();
    let ed = with_editor(|e| e.hwnd);
    let sr = with_search(|s| s.hwnd);
    if !fg.is_null() && fg == ed && IsWindowVisible(ed) != 0 {
        flush_pending_save();
        ShowWindow(ed, SW_HIDE);
        return true;
    }
    if !fg.is_null() && fg == sr && IsWindowVisible(sr) != 0 {
        ShowWindow(sr, SW_HIDE);
        return true;
    }
    false
}

unsafe fn work_area_for_rect(rect: &RECT) -> RECT {
    let hmon = MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST);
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

unsafe fn flush_pending_save() {
    let pending = try_with_editor(|st| {
        if st.dirty {
            st.dirty = false;
            Some((st.hwnd, st.note.clone()))
        } else {
            None
        }
    })
    .flatten();
    if let Some((hwnd, Some(note))) = pending {
        if !hwnd.is_null() {
            KillTimer(hwnd, TIMER_AUTOSAVE);
        }
        notes::update_content(&note);
        crate::widget::refresh_notes();
    }
}

/// Opens (or focuses) the borderless Note Editor window for `note_id` positioned on the dock's monitor.
pub unsafe fn open_note(note_id: i64, dock_rect: RECT, edge: DockEdge, light: bool) {
    flush_pending_save();
    let Some(note) = notes::get_note(note_id) else {
        return;
    };
    let hwnd = ensure_editor_hwnd();
    if hwnd.is_null() {
        return;
    }

    let dpi = GetDpiForWindow(hwnd).max(96);
    let s = |v: i32| v * dpi as i32 / 96;
    let width = s(360);
    let height = s(400);

    let wa = work_area_for_rect(&dock_rect);
    let margin = s(14);

    let (x, y) = match edge {
        DockEdge::Taskbar => {
            let cx = (dock_rect.left + dock_rect.right) / 2;
            let px = (cx - width / 2).clamp(wa.left + margin, (wa.right - width - margin).max(wa.left + margin));
            let py = (dock_rect.bottom - height - margin)
                .clamp(wa.top + margin, (wa.bottom - height - margin).max(wa.top + margin));
            (px, py)
        }
        DockEdge::Right => (
            (dock_rect.left - width - margin).max(wa.left + margin),
            ((dock_rect.top + dock_rect.bottom - height) / 2)
                .clamp(wa.top + margin, (wa.bottom - height - margin).max(wa.top + margin)),
        ),
        DockEdge::Left => (
            (dock_rect.right + margin).min((wa.right - width - margin).max(wa.left + margin)),
            ((dock_rect.top + dock_rect.bottom - height) / 2)
                .clamp(wa.top + margin, (wa.bottom - height - margin).max(wa.top + margin)),
        ),
    };

    let (title_edit, body_edit) = with_editor(|st| {
        st.dpi = dpi;
        st.light = light;
        st.palette_open = false;
        st.hovered_btn = None;
        st.suppress_change = true;
        st.note = Some(note.clone());
        (st.title_edit, st.body_edit)
    });

    apply_editor_layout(width, height);

    let wtitle = wide(&note.title);
    SetWindowTextW(title_edit, wtitle.as_ptr());
    let crlf_body = normalize_crlf(&note.body);
    let wbody = wide(&crlf_body);
    SetWindowTextW(body_edit, wbody.as_ptr());

    with_editor(|st| {
        st.suppress_change = false;
    });

    let z_order = if note.pinned {
        HWND_TOPMOST
    } else {
        HWND_TOP
    };
    SetWindowPos(hwnd, z_order, x, y, width, height, SWP_SHOWWINDOW);
    InvalidateRect(hwnd, null(), 1);
    SetForegroundWindow(hwnd);
    let focus_hwnd = with_editor(|st| {
        if note.title.is_empty() && note.body.is_empty() {
            st.title_edit
        } else {
            st.body_edit
        }
    });
    if !focus_hwnd.is_null() {
        SetFocus(focus_hwnd);
    }
}

unsafe fn ensure_editor_hwnd() -> HWND {
    let existing = with_editor(|e| e.hwnd);
    if !existing.is_null() && IsWindow(existing) != 0 {
        return existing;
    }
    let hinst = GetModuleHandleW(null());
    let class = wide(EDITOR_CLASS);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        class.as_ptr(),
        wide("DockNotes Editor").as_ptr(),
        WS_POPUP | WS_CLIPCHILDREN,
        0,
        0,
        360,
        400,
        null_mut(),
        null_mut(),
        hinst,
        null(),
    );
    if !hwnd.is_null() {
        let pref: u32 = DWMWCP_ROUND as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );

        let edit_class = wide("EDIT");
        let title_edit = CreateWindowExW(
            0,
            edit_class.as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
            16,
            52,
            328,
            28,
            hwnd,
            IDC_TITLE_EDIT as HMENU,
            hinst,
            null(),
        );
        let body_edit = CreateWindowExW(
            0,
            edit_class.as_ptr(),
            wide("").as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_WANTRETURN as u32,
            16,
            92,
            328,
            256,
            hwnd,
            IDC_BODY_EDIT as HMENU,
            hinst,
            null(),
        );

        let cue = wide(t().untitled_note);
        SendMessageW(title_edit, EM_SETCUEBANNER_MSG, 1, cue.as_ptr() as isize);

        with_editor(|st| {
            st.hwnd = hwnd;
            st.title_edit = title_edit;
            st.body_edit = body_edit;
        });
    }
    hwnd
}

unsafe fn apply_editor_layout(width: i32, height: i32) {
    let (title_edit, body_edit, font_title, font_body, top_offset, pad_x, title_h, body_top, body_h) =
        with_editor(|st| {
            let s = |v: i32| v * st.dpi as i32 / 96;
            if !st.font_title.is_null() {
                DeleteObject(st.font_title);
            }
            if !st.font_body.is_null() {
                DeleteObject(st.font_body);
            }
            if !st.bg_brush.is_null() {
                DeleteObject(st.bg_brush);
            }

            st.font_title = render::create_font(s(16), FontStyle::Bold);
            st.font_body = render::create_font(s(13), FontStyle::Regular);

            let p = Palette::for_mode(st.light);
            st.bg_brush = CreateSolidBrush(rgb_to_colorref(p.paper));

            let top_offset = if st.palette_open { s(82) } else { s(50) };
            let pad_x = s(18);
            let title_h = s(28);
            let body_top = top_offset + title_h + s(10);
            let footer_h = s(40);
            let body_h = (height - body_top - footer_h - s(8)).max(s(80));

            // Compute interactive button hit rects
            st.btn_rects.clear();
            let btn_y = s(10);
            let btn_sz = s(28);
            let mut rx = width - s(12) - btn_sz;

            for btn in [
                EditorBtn::Close,
                EditorBtn::Delete,
                EditorBtn::Archive,
                EditorBtn::Copy,
                EditorBtn::Pin,
                EditorBtn::Palette,
            ] {
                st.btn_rects.push((
                    btn,
                    RECT {
                        left: rx,
                        top: btn_y,
                        right: rx + btn_sz,
                        bottom: btn_y + btn_sz,
                    },
                ));
                rx -= btn_sz + s(4);
            }

            if st.palette_open {
                let mut dot_x = s(18);
                let dot_y = s(46);
                let dot_sz = s(24);
                for c in NoteColor::ALL {
                    st.btn_rects.push((
                        EditorBtn::ColorDot(c),
                        RECT {
                            left: dot_x,
                            top: dot_y,
                            right: dot_x + dot_sz,
                            bottom: dot_y + dot_sz,
                        },
                    ));
                    dot_x += dot_sz + s(8);
                }
            }

            // Bottom toolbar formatting buttons
            let fmt_y = height - s(34);
            let mut fx = s(14);
            for btn in [EditorBtn::FmtBold, EditorBtn::FmtItalic, EditorBtn::FmtTodo] {
                st.btn_rects.push((
                    btn,
                    RECT {
                        left: fx,
                        top: fmt_y,
                        right: fx + s(28),
                        bottom: fmt_y + s(26),
                    },
                ));
                fx += s(32);
            }

            (
                st.title_edit,
                st.body_edit,
                st.font_title,
                st.font_body,
                top_offset,
                pad_x,
                title_h,
                body_top,
                body_h,
            )
        });

    SendMessageW(title_edit, WM_SETFONT, font_title as usize, 1);
    SendMessageW(body_edit, WM_SETFONT, font_body as usize, 1);

    SetWindowPos(
        title_edit,
        null_mut(),
        pad_x,
        top_offset,
        width - pad_x * 2,
        title_h,
        SWP_NOZORDER,
    );
    SetWindowPos(
        body_edit,
        null_mut(),
        pad_x,
        body_top,
        width - pad_x * 2,
        body_h,
        SWP_NOZORDER,
    );
}

#[inline]
fn rgb_to_colorref(rgb: u32) -> u32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    (b << 16) | (g << 8) | r
}

fn normalize_crlf(s: &str) -> String {
    let unix = s.replace("\r\n", "\n");
    unix.replace('\n', "\r\n")
}

fn normalize_lf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

unsafe fn read_window_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..copied.max(0) as usize])
}

unsafe fn wrap_body_selection(body_edit: HWND, prefix: &str, suffix: &str) {
    let mut start: u32 = 0;
    let mut end: u32 = 0;
    SendMessageW(
        body_edit,
        EM_GETSEL_MSG,
        &mut start as *mut u32 as usize,
        &mut end as *mut u32 as isize,
    );
    let full = read_window_text(body_edit);
    let utf16: Vec<u16> = full.encode_utf16().collect();
    let s_idx = (start as usize).min(utf16.len());
    let e_idx = (end as usize).min(utf16.len());
    let selected = String::from_utf16_lossy(&utf16[s_idx..e_idx]);
    let replacement = format!("{prefix}{selected}{suffix}");
    let wrep = wide(&replacement);
    SendMessageW(body_edit, EM_REPLACESEL_MSG, 1, wrep.as_ptr() as isize);
    SetFocus(body_edit);
}

pub unsafe fn copy_to_clipboard(hwnd: HWND, text: &str) -> bool {
    if OpenClipboard(hwnd) == 0 {
        return false;
    }
    EmptyClipboard();
    let utf16 = wide(text);
    let bytes = utf16.len() * 2;
    let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if hmem.is_null() {
        CloseClipboard();
        return false;
    }
    let ptr = GlobalLock(hmem);
    if ptr.is_null() {
        GlobalFree(hmem);
        CloseClipboard();
        return false;
    }
    std::ptr::copy_nonoverlapping(utf16.as_ptr() as *const u8, ptr as *mut u8, bytes);
    GlobalUnlock(hmem);
    if SetClipboardData(13u32, hmem).is_null() {
        GlobalFree(hmem);
        CloseClipboard();
        return false;
    }
    CloseClipboard();
    true
}

unsafe extern "system" fn editor_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            try_with_editor(|st| {
                let p = Palette::for_mode(st.light);
                SetTextColor(hdc, rgb_to_colorref(p.ink));
                SetBkColor(hdc, rgb_to_colorref(p.paper));
                st.bg_brush as isize
            })
            .unwrap_or(0)
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            let code = ((wparam >> 16) & 0xFFFF) as u16;
            if (id == IDC_TITLE_EDIT || id == IDC_BODY_EDIT) && code == EN_CHANGE_CODE {
                let edits = try_with_editor(|st| {
                    if st.suppress_change {
                        None
                    } else {
                        st.note.as_ref().map(|n| (n.id, st.title_edit, st.body_edit))
                    }
                })
                .flatten();

                if let Some((note_id, t_edit, b_edit)) = edits {
                    let new_title = read_window_text(t_edit);
                    let new_body = normalize_lf(&read_window_text(b_edit));
                    try_with_editor(|st| {
                        if let Some(ref mut note) = st.note {
                            if note.id == note_id {
                                note.title = new_title;
                                note.body = new_body;
                                st.dirty = true;
                            }
                        }
                    });
                    // Debounce SQLite encryption + disk sync for 300ms
                    SetTimer(hwnd, TIMER_AUTOSAVE, 300, None);
                }
            }
            0
        }
        WM_TIMER => {
            match wparam {
                TIMER_AUTOSAVE => {
                    KillTimer(hwnd, TIMER_AUTOSAVE);
                    flush_pending_save();
                }
                TIMER_COPIED_FLASH => {
                    KillTimer(hwnd, TIMER_COPIED_FLASH);
                    with_editor(|st| st.copied_flash_ticks = 0);
                    InvalidateRect(hwnd, null(), 0);
                }
                _ => {}
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut need_repaint = false;
            with_editor(|st| {
                let hit = st
                    .btn_rects
                    .iter()
                    .find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
                    .map(|(b, _)| *b);
                if hit != st.hovered_btn {
                    st.hovered_btn = hit;
                    need_repaint = true;
                }
            });
            if need_repaint {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = with_editor(|st| {
                st.btn_rects
                    .iter()
                    .find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
                    .map(|(b, _)| *b)
            });

            if let Some(btn) = hit {
                handle_editor_button(hwnd, btn);
                return 0;
            }

            // Dragging the header area moves the borderless note window
            let s_hdr = with_editor(|st| (44 * st.dpi as i32) / 96);
            if y < s_hdr {
                ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
            }
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_editor(hwnd, hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_CLOSE => {
            flush_pending_save();
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_editor_button(hwnd: HWND, btn: EditorBtn) {
    let mut rc: RECT = zeroed();
    GetWindowRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;

    match btn {
        EditorBtn::Close => {
            flush_pending_save();
            ShowWindow(hwnd, SW_HIDE);
        }
        EditorBtn::Palette => {
            with_editor(|st| {
                st.palette_open = !st.palette_open;
            });
            apply_editor_layout(w, h);
            InvalidateRect(hwnd, null(), 1);
        }
        EditorBtn::ColorDot(color) => {
            with_editor(|st| {
                if let Some(ref mut n) = st.note {
                    n.color = color;
                    notes::set_color(n.id, color);
                }
                st.palette_open = false;
            });
            apply_editor_layout(w, h);
            crate::widget::refresh_notes();
            InvalidateRect(hwnd, null(), 1);
        }
        EditorBtn::Pin => {
            let pinned = with_editor(|st| {
                if let Some(ref mut n) = st.note {
                    n.pinned = !n.pinned;
                    notes::set_pinned(n.id, n.pinned);
                    n.pinned
                } else {
                    false
                }
            });
            let z = if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST };
            SetWindowPos(
                hwnd,
                z,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            crate::widget::refresh_notes();
            InvalidateRect(hwnd, null(), 0);
        }
        EditorBtn::Copy => {
            let text = with_editor(|st| {
                st.note
                    .as_ref()
                    .map(|n| {
                        if n.title.trim().is_empty() {
                            n.body.clone()
                        } else {
                            format!("{}\r\n\r\n{}", n.title, n.body)
                        }
                    })
                    .unwrap_or_default()
            });
            copy_to_clipboard(hwnd, &text);
            with_editor(|st| st.copied_flash_ticks = 1);
            SetTimer(hwnd, TIMER_COPIED_FLASH, 1500, None);
            InvalidateRect(hwnd, null(), 0);
        }
        EditorBtn::Archive => {
            with_editor(|st| {
                if let Some(ref mut n) = st.note {
                    n.archived = !n.archived;
                    notes::set_archived(n.id, n.archived);
                }
            });
            ShowWindow(hwnd, SW_HIDE);
            crate::widget::refresh_notes();
            refresh_search_if_visible();
        }
        EditorBtn::Delete => {
            let id = with_editor(|st| st.note.as_ref().map(|n| n.id));
            if let Some(note_id) = id {
                notes::delete_note(note_id);
            }
            ShowWindow(hwnd, SW_HIDE);
            crate::widget::refresh_notes();
            refresh_search_if_visible();
        }
        EditorBtn::FmtBold => {
            let edit = with_editor(|st| st.body_edit);
            wrap_body_selection(edit, "**", "**");
        }
        EditorBtn::FmtItalic => {
            let edit = with_editor(|st| st.body_edit);
            wrap_body_selection(edit, "*", "*");
        }
        EditorBtn::FmtTodo => {
            let edit = with_editor(|st| st.body_edit);
            wrap_body_selection(edit, "\r\n- [ ] ", "");
        }
    }
}

unsafe fn paint_editor(hwnd: HWND, hdc: HDC) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let Some(mut canvas) = Canvas::new(w, h) else {
        return;
    };

    with_editor(|st| {
        let s = |v: i32| v * st.dpi as i32 / 96;
        let p = Palette::for_mode(st.light);
        let hdr_bg = st
            .note
            .as_ref()
            .map(|n| n.color.header_tint_rgb(st.light))
            .unwrap_or(p.paper_2);
        let accent = st
            .note
            .as_ref()
            .map(|n| n.color.accent_rgb())
            .unwrap_or(p.muted);

        canvas.fill_round_rect(0, 0, w, h, 0.0, p.paper, 255);
        let hdr_h = if st.palette_open { s(76) } else { s(44) };
        canvas.fill_round_rect(0, 0, w, hdr_h, 0.0, hdr_bg, 255);
        // Archival pigment top edge rule (3px)
        canvas.fill_round_rect(0, 0, w, s(3), 0.0, accent, 255);
        // Crisp 1px rule separating header from editor body
        canvas.fill_round_rect(0, hdr_h - 1, w, 1, 0.0, p.rule, 255);

        // Divider below title edit
        let div_y = hdr_h + s(34);
        canvas.fill_round_rect(s(18), div_y, w - s(36), 1, 0.0, p.rule, 210);

        // Footer bar with crisp top rule
        let footer_y = h - s(38);
        canvas.fill_round_rect(0, footer_y, w, s(38), 0.0, p.paper_2, 255);
        canvas.fill_round_rect(0, footer_y, w, 1, 0.0, p.rule, 255);

        // Outer window hairline border
        canvas.stroke_round_rect(0, 0, w, h, s(6) as f32, 1.0, p.rule, 255);

        // Header label (no decorative status dot — Hallmark Floor 10)
        let font_small = render::create_font(s(11), FontStyle::Regular);
        let badge_label = if st.copied_flash_ticks > 0 {
            t().copied_toast
        } else {
            "DockNotes"
        };
        canvas.draw_text_layered(
            badge_label,
            RECT {
                left: s(18),
                top: s(10),
                right: s(150),
                bottom: s(38),
            },
            font_small,
            p.ink_2,
            245,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );

        let pinned = st.note.as_ref().is_some_and(|n| n.pinned);
        let archived = st.note.as_ref().is_some_and(|n| n.archived);
        let active_color = st.note.as_ref().map(|n| n.color).unwrap_or(NoteColor::Gold);

        for &(btn, brc) in &st.btn_rects {
            let is_hov = st.hovered_btn == Some(btn);
            let bw = brc.right - brc.left;
            let bh = brc.bottom - brc.top;
            match btn {
                EditorBtn::ColorDot(c) => {
                    canvas.fill_round_rect(
                        brc.left,
                        brc.top,
                        bw,
                        bh,
                        s(4) as f32,
                        c.accent_rgb(),
                        255,
                    );
                    if c == active_color || is_hov {
                        canvas.stroke_round_rect(
                            brc.left - 1,
                            brc.top - 1,
                            bw + 2,
                            bh + 2,
                            s(5) as f32,
                            1.5,
                            p.ink,
                            245,
                        );
                    }
                    if c == active_color {
                        canvas.draw_icon(
                            Icon::Check,
                            brc.left,
                            brc.top,
                            bw,
                            bh,
                            s(14) as u32,
                            0x1D1C1A,
                            255,
                        );
                    }
                }
                _ => {
                    if is_hov {
                        let h_col = if btn == EditorBtn::Delete {
                            p.danger
                        } else {
                            p.paper_3
                        };
                        canvas.fill_round_rect(
                            brc.left,
                            brc.top,
                            bw,
                            bh,
                            s(4) as f32,
                            h_col,
                            255,
                        );
                    }
                    let (icon, col) = match btn {
                        EditorBtn::Palette => (Icon::Palette, accent),
                        EditorBtn::Pin => (
                            if pinned { Icon::Pin } else { Icon::PinOff },
                            if pinned { accent } else { p.ink_2 },
                        ),
                        EditorBtn::Copy => (Icon::Copy, p.ink_2),
                        EditorBtn::Archive => (
                            if archived {
                                Icon::ArchiveRestore
                            } else {
                                Icon::Archive
                            },
                            p.ink_2,
                        ),
                        EditorBtn::Delete => (
                            Icon::Trash2,
                            if is_hov { p.paper } else { p.ink_2 },
                        ),
                        EditorBtn::Close => (Icon::X, p.ink),
                        EditorBtn::FmtBold => (Icon::Bold, p.ink_2),
                        EditorBtn::FmtItalic => (Icon::Italic, p.ink_2),
                        EditorBtn::FmtTodo => (Icon::ListTodo, p.ink_2),
                        EditorBtn::ColorDot(_) => unreachable!(),
                    };
                    canvas.draw_icon(
                        icon,
                        brc.left,
                        brc.top,
                        bw,
                        bh,
                        s(15) as u32,
                        col,
                        245,
                    );
                }
            }
        }

        // Quiet encryption label in bottom right of footer (no loud neon green)
        canvas.draw_icon(
            Icon::Lock,
            w - s(144),
            footer_y + s(9),
            s(16),
            s(20),
            s(14) as u32,
            p.muted,
            225,
        );
        canvas.draw_text_layered(
            t().encrypted_badge,
            RECT {
                left: w - s(124),
                top: footer_y,
                right: w - s(12),
                bottom: h,
            },
            font_small,
            p.muted,
            230,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        DeleteObject(font_small);
    });

    BitBlt(hdc, 0, 0, w, h, canvas.hdc, 0, 0, SRCCOPY);
}

// =========================================================================================
// Search & Archive Drawer Window (`DockNotesSearchWnd`)
// =========================================================================================

pub unsafe fn toggle_search_drawer(dock_rect: RECT, edge: DockEdge, light: bool) {
    let existing = with_search(|s| s.hwnd);
    if !existing.is_null() && IsWindow(existing) != 0 && IsWindowVisible(existing) != 0 {
        ShowWindow(existing, SW_HIDE);
        return;
    }
    open_search_drawer(dock_rect, edge, light);
}

pub unsafe fn open_search_drawer(dock_rect: RECT, edge: DockEdge, light: bool) {
    let hwnd = ensure_search_hwnd();
    if hwnd.is_null() {
        return;
    }

    let dpi = GetDpiForWindow(hwnd).max(96);
    let s = |v: i32| v * dpi as i32 / 96;
    let width = s(380);
    let height = s(468);

    let wa = work_area_for_rect(&dock_rect);
    let margin = s(14);

    let (x, y) = match edge {
        DockEdge::Taskbar => {
            let cx = (dock_rect.left + dock_rect.right) / 2;
            let px = (cx - width / 2).clamp(wa.left + margin, (wa.right - width - margin).max(wa.left + margin));
            let py = (dock_rect.bottom - height - margin)
                .clamp(wa.top + margin, (wa.bottom - height - margin).max(wa.top + margin));
            (px, py)
        }
        DockEdge::Right => (
            (dock_rect.left - width - margin).max(wa.left + margin),
            ((dock_rect.top + dock_rect.bottom - height) / 2)
                .clamp(wa.top + margin, (wa.bottom - height - margin).max(wa.top + margin)),
        ),
        DockEdge::Left => (
            (dock_rect.right + margin).min((wa.right - width - margin).max(wa.left + margin)),
            ((dock_rect.top + dock_rect.bottom - height) / 2)
                .clamp(wa.top + margin, (wa.bottom - height - margin).max(wa.top + margin)),
        ),
    };

    with_search(|st| {
        st.dpi = dpi;
        st.light = light;
    });
    apply_search_layout(width, height);
    let all = notes::list_all();
    with_search(|st| {
        st.all_notes = all;
        st.scroll_offset = 0;
        st.results = notes::filter_notes(&st.all_notes, &st.query, st.filter);
        rebuild_search_row_hits(st, width);
    });

    SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_SHOWWINDOW);
    InvalidateRect(hwnd, null(), 1);
    SetForegroundWindow(hwnd);
    let edit = with_search(|st| st.search_edit);
    if !edit.is_null() {
        SetFocus(edit);
    }
}

pub unsafe fn refresh_search_if_visible() {
    let visible = with_search(|st| !st.hwnd.is_null() && IsWindowVisible(st.hwnd) != 0);
    if !visible {
        return;
    }
    let all = notes::list_all();
    let hwnd = with_search(|st| {
        let s = |v: i32| v * st.dpi as i32 / 96;
        st.all_notes = all;
        st.results = notes::filter_notes(&st.all_notes, &st.query, st.filter);
        st.scroll_offset = st
            .scroll_offset
            .min(st.results.len().saturating_sub(MAX_SEARCH_VISIBLE));
        rebuild_search_row_hits(st, s(380));
        st.hwnd
    });
    if !hwnd.is_null() {
        InvalidateRect(hwnd, null(), 0);
    }
}

unsafe fn ensure_search_hwnd() -> HWND {
    let existing = with_search(|s| s.hwnd);
    if !existing.is_null() && IsWindow(existing) != 0 {
        return existing;
    }
    let hinst = GetModuleHandleW(null());
    let class = wide(SEARCH_CLASS);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class.as_ptr(),
        wide("DockNotes Search & Archive").as_ptr(),
        WS_POPUP | WS_CLIPCHILDREN,
        0,
        0,
        380,
        468,
        null_mut(),
        null_mut(),
        hinst,
        null(),
    );
    if !hwnd.is_null() {
        let pref: u32 = DWMWCP_ROUND as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
        let edit_class = wide("EDIT");
        let search_edit = CreateWindowExW(
            0,
            edit_class.as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
            44,
            52,
            310,
            24,
            hwnd,
            IDC_SEARCH_EDIT as HMENU,
            hinst,
            null(),
        );
        let cue = wide(t().search_placeholder);
        SendMessageW(search_edit, EM_SETCUEBANNER_MSG, 1, cue.as_ptr() as isize);

        with_search(|st| {
            st.hwnd = hwnd;
            st.search_edit = search_edit;
        });
    }
    hwnd
}

unsafe fn apply_search_layout(width: i32, _height: i32) {
    let (search_edit, font_input, s_44, s_52, s_w, s_22) = with_search(|st| {
        let s = |v: i32| v * st.dpi as i32 / 96;
        if !st.font_input.is_null() {
            DeleteObject(st.font_input);
        }
        if !st.bg_brush.is_null() {
            DeleteObject(st.bg_brush);
        }
        st.font_input = render::create_font(s(13), FontStyle::Regular);
        let p = Palette::for_mode(st.light);
        st.bg_brush = CreateSolidBrush(rgb_to_colorref(p.paper_2));

        st.close_rect = RECT {
            left: width - s(38),
            top: s(10),
            right: width - s(10),
            bottom: s(38),
        };

        let tab_y = s(88);
        let tab_w = (width - s(32) - s(16)) / 3;
        st.tab_rects = [
            (
                SearchFilter::All,
                RECT {
                    left: s(16),
                    top: tab_y,
                    right: s(16) + tab_w,
                    bottom: tab_y + s(28),
                },
            ),
            (
                SearchFilter::Active,
                RECT {
                    left: s(16) + tab_w + s(8),
                    top: tab_y,
                    right: s(16) + tab_w * 2 + s(8),
                    bottom: tab_y + s(28),
                },
            ),
            (
                SearchFilter::Archived,
                RECT {
                    left: s(16) + (tab_w + s(8)) * 2,
                    top: tab_y,
                    right: width - s(16),
                    bottom: tab_y + s(28),
                },
            ),
        ];

        (
            st.search_edit,
            st.font_input,
            s(44),
            s(52),
            width - s(64),
            s(22),
        )
    });

    SendMessageW(search_edit, WM_SETFONT, font_input as usize, 1);
    SetWindowPos(
        search_edit,
        null_mut(),
        s_44,
        s_52,
        s_w,
        s_22,
        SWP_NOZORDER,
    );
}

fn rebuild_search_row_hits(st: &mut SearchState, width: i32) {
    let s = |v: i32| v * st.dpi as i32 / 96;
    st.row_hits.clear();
    let mut y = s(124);
    let row_h = s(54);
    let gap = s(6);
    let start = st
        .scroll_offset
        .min(st.results.len().saturating_sub(MAX_SEARCH_VISIBLE));
    let end = (start + MAX_SEARCH_VISIBLE).min(st.results.len());
    for note in &st.results[start..end] {
        st.row_hits.push(SearchRowHit {
            note_id: note.id,
            archived: note.archived,
            row_rect: RECT {
                left: s(16),
                top: y,
                right: width - s(16),
                bottom: y + row_h,
            },
            action_rect: RECT {
                left: width - s(76),
                top: y + s(13),
                right: width - s(48),
                bottom: y + s(41),
            },
            delete_rect: RECT {
                left: width - s(46),
                top: y + s(13),
                right: width - s(20),
                bottom: y + s(41),
            },
        });
        y += row_h + gap;
    }
}

unsafe extern "system" fn search_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            try_with_search(|st| {
                let p = Palette::for_mode(st.light);
                SetTextColor(hdc, rgb_to_colorref(p.ink));
                SetBkColor(hdc, rgb_to_colorref(p.paper_2));
                st.bg_brush as isize
            })
            .unwrap_or(0)
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            let code = ((wparam >> 16) & 0xFFFF) as u16;
            if id == IDC_SEARCH_EDIT && code == EN_CHANGE_CODE {
                let edit = try_with_search(|st| st.search_edit).unwrap_or(null_mut());
                if !edit.is_null() {
                    let q = read_window_text(edit);
                    try_with_search(|st| {
                        st.query = q;
                        st.scroll_offset = 0;
                        st.results = notes::filter_notes(&st.all_notes, &st.query, st.filter);
                        let s = |v: i32| v * st.dpi as i32 / 96;
                        rebuild_search_row_hits(st, s(380));
                    });
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE as usize {
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            let scrolled = with_search(|st| {
                if st.results.len() <= MAX_SEARCH_VISIBLE {
                    return false;
                }
                let max_off = st.results.len() - MAX_SEARCH_VISIBLE;
                let old = st.scroll_offset;
                if delta < 0 {
                    st.scroll_offset = (st.scroll_offset + 1).min(max_off);
                } else if delta > 0 {
                    st.scroll_offset = st.scroll_offset.saturating_sub(1);
                }
                if st.scroll_offset != old {
                    let s = |v: i32| v * st.dpi as i32 / 96;
                    rebuild_search_row_hits(st, s(380));
                    true
                } else {
                    false
                }
            });
            if scrolled {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut repaint = false;
            with_search(|st| {
                let hov = st
                    .row_hits
                    .iter()
                    .find(|r| {
                        x >= r.row_rect.left
                            && x < r.row_rect.right
                            && y >= r.row_rect.top
                            && y < r.row_rect.bottom
                    })
                    .map(|r| r.note_id);
                if hov != st.hovered_row {
                    st.hovered_row = hov;
                    repaint = true;
                }
            });
            if repaint {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;

            let in_rect =
                |r: RECT| -> bool { x >= r.left && x < r.right && y >= r.top && y < r.bottom };

            let close_clicked = with_search(|st| in_rect(st.close_rect));
            if close_clicked {
                ShowWindow(hwnd, SW_HIDE);
                return 0;
            }

            // Filter tabs
            let tab_clicked = with_search(|st| {
                st.tab_rects
                    .iter()
                    .find(|(_, r)| in_rect(*r))
                    .map(|(f, _)| *f)
            });
            if let Some(filter) = tab_clicked {
                with_search(|st| {
                    st.filter = filter;
                    st.scroll_offset = 0;
                    st.results = notes::filter_notes(&st.all_notes, &st.query, st.filter);
                    let s = |v: i32| v * st.dpi as i32 / 96;
                    rebuild_search_row_hits(st, s(380));
                });
                InvalidateRect(hwnd, null(), 0);
                return 0;
            }

            // Row clicks
            enum RowAct {
                ToggleArchive(i64, bool),
                Delete(i64),
                Open(i64),
            }
            let act = with_search(|st| {
                for row in &st.row_hits {
                    if in_rect(row.action_rect) {
                        return Some(RowAct::ToggleArchive(row.note_id, !row.archived));
                    }
                    if in_rect(row.delete_rect) {
                        return Some(RowAct::Delete(row.note_id));
                    }
                    if in_rect(row.row_rect) {
                        return Some(RowAct::Open(row.note_id));
                    }
                }
                None
            });

            if let Some(a) = act {
                match a {
                    RowAct::ToggleArchive(id, arch) => {
                        notes::set_archived(id, arch);
                        crate::widget::refresh_notes();
                        refresh_search_if_visible();
                    }
                    RowAct::Delete(id) => {
                        notes::delete_note(id);
                        crate::widget::refresh_notes();
                        refresh_search_if_visible();
                    }
                    RowAct::Open(id) => {
                        let mut rc: RECT = zeroed();
                        GetWindowRect(hwnd, &mut rc);
                        let light = with_search(|st| st.light);
                        ShowWindow(hwnd, SW_HIDE);
                        open_note(id, rc, crate::settings::dock_edge(), light);
                    }
                }
                return 0;
            }

            let s_hdr = with_search(|st| (42 * st.dpi as i32) / 96);
            if y < s_hdr {
                ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
            }
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_search(hwnd, hdc);
            EndPaint(hwnd, &ps);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_search(hwnd: HWND, hdc: HDC) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let Some(mut canvas) = Canvas::new(w, h) else {
        return;
    };

    with_search(|st| {
        let s = |v: i32| v * st.dpi as i32 / 96;
        let p = Palette::for_mode(st.light);

        canvas.fill_round_rect(0, 0, w, h, 0.0, p.paper, 255);
        canvas.stroke_round_rect(0, 0, w, h, s(6) as f32, 1.0, p.rule, 255);

        let font_hdr = render::create_font(s(14), FontStyle::SemiBold);
        let font_title = render::create_font(s(13), FontStyle::SemiBold);
        let font_sub = render::create_font(s(11), FontStyle::Regular);

        // Header
        canvas.draw_icon(
            Icon::Archive,
            s(16),
            s(12),
            s(20),
            s(20),
            s(15) as u32,
            p.ink_2,
            245,
        );
        canvas.draw_text_layered(
            t().search_archive_menu,
            RECT {
                left: s(42),
                top: s(8),
                right: w - s(48),
                bottom: s(38),
            },
            font_hdr,
            p.ink,
            255,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
        canvas.draw_icon(
            Icon::X,
            st.close_rect.left,
            st.close_rect.top,
            st.close_rect.right - st.close_rect.left,
            st.close_rect.bottom - st.close_rect.top,
            s(15) as u32,
            p.ink,
            240,
        );

        // Search input box frame (crisp 4px radius, 1px hairline)
        canvas.fill_round_rect(
            s(16),
            s(46),
            w - s(32),
            s(34),
            s(4) as f32,
            p.paper_2,
            255,
        );
        canvas.stroke_round_rect(
            s(16),
            s(46),
            w - s(32),
            s(34),
            s(4) as f32,
            1.0,
            p.rule,
            255,
        );
        canvas.draw_icon(
            Icon::Search,
            s(22),
            s(52),
            s(18),
            s(22),
            s(15) as u32,
            p.muted,
            235,
        );

        // Editorial underlined tabs (active gets a 2px ink bar — no loud blue pill boxes)
        let tr = t();
        let tab_bottom = s(88) + s(28);
        canvas.fill_round_rect(s(16), tab_bottom, w - s(32), 1, 0.0, p.rule, 255);
        for &(flt, trc) in &st.tab_rects {
            let active = st.filter == flt;
            let label = match flt {
                SearchFilter::All => tr.tab_all,
                SearchFilter::Active => tr.tab_active,
                SearchFilter::Archived => tr.tab_archived,
            };
            canvas.draw_text_layered(
                label,
                trc,
                if active { font_title } else { font_sub },
                if active { p.ink } else { p.muted },
                255,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
            if active {
                canvas.fill_round_rect(
                    trc.left + s(6),
                    trc.bottom - 2,
                    (trc.right - trc.left) - s(12),
                    2,
                    0.0,
                    p.ink,
                    255,
                );
            }
        }

        // Ruled result rows (flat list with 1px hairlines, no card-inside-card soup)
        if st.results.is_empty() {
            canvas.draw_text_layered(
                tr.no_notes_found,
                RECT {
                    left: s(20),
                    top: s(160),
                    right: w - s(20),
                    bottom: s(220),
                },
                font_title,
                p.muted,
                220,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        } else {
            let start = st
                .scroll_offset
                .min(st.results.len().saturating_sub(MAX_SEARCH_VISIBLE));
            let end = (start + MAX_SEARCH_VISIBLE).min(st.results.len());
            for (idx, (note, hit)) in st.results[start..end]
                .iter()
                .zip(st.row_hits.iter())
                .enumerate()
            {
                let rrc = hit.row_rect;
                let rw = rrc.right - rrc.left;
                let rh = rrc.bottom - rrc.top;
                let hov = st.hovered_row == Some(note.id);
                if hov {
                    canvas.fill_round_rect(rrc.left, rrc.top, rw, rh, 0.0, p.paper_2, 255);
                }
                if idx > 0 {
                    canvas.fill_round_rect(rrc.left, rrc.top, rw, 1, 0.0, p.rule, 220);
                }
                canvas.fill_round_rect(
                    rrc.left + s(4),
                    rrc.top + s(11),
                    s(3),
                    rh - s(22),
                    s(1) as f32,
                    note.color.accent_rgb(),
                    255,
                );

                let title = note.display_title();
                canvas.draw_text_layered(
                    &title,
                    RECT {
                        left: rrc.left + s(16),
                        top: rrc.top + s(7),
                        right: hit.action_rect.left - s(6),
                        bottom: rrc.top + s(27),
                    },
                    font_title,
                    p.ink,
                    255,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                let snippet = note.preview_snippet();
                canvas.draw_text_layered(
                    &snippet,
                    RECT {
                        left: rrc.left + s(16),
                        top: rrc.top + s(27),
                        right: hit.action_rect.left - s(6),
                        bottom: rrc.bottom - s(6),
                    },
                    font_sub,
                    p.muted,
                    235,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                );

                let act_icon = if note.archived {
                    Icon::ArchiveRestore
                } else {
                    Icon::Archive
                };
                canvas.draw_icon(
                    act_icon,
                    hit.action_rect.left,
                    hit.action_rect.top,
                    hit.action_rect.right - hit.action_rect.left,
                    hit.action_rect.bottom - hit.action_rect.top,
                    s(15) as u32,
                    if note.archived { p.ink } else { p.muted },
                    240,
                );
                canvas.draw_icon(
                    Icon::Trash2,
                    hit.delete_rect.left,
                    hit.delete_rect.top,
                    hit.delete_rect.right - hit.delete_rect.left,
                    hit.delete_rect.bottom - hit.delete_rect.top,
                    s(15) as u32,
                    p.danger,
                    230,
                );
            }
        }

        // Subtle 2px scrollbar thumb on the right edge when search results scroll
        if st.results.len() > MAX_SEARCH_VISIBLE {
            let start = st
                .scroll_offset
                .min(st.results.len().saturating_sub(MAX_SEARCH_VISIBLE));
            let track_x = w - s(8);
            let track_top = s(128);
            let track_h = (s(294) - s(8)).max(s(24));
            let max_off = (st.results.len() - MAX_SEARCH_VISIBLE) as f32;
            let ratio = MAX_SEARCH_VISIBLE as f32 / st.results.len() as f32;
            let thumb_h = ((track_h as f32) * ratio).max(s(20) as f32) as i32;
            let thumb_y = track_top
                + (((track_h - thumb_h) as f32) * (start as f32 / max_off.max(1.0))) as i32;
            canvas.fill_round_rect(track_x, thumb_y, s(2), thumb_h, s(1) as f32, p.muted, 235);
        }

        // Bottom hotkey legend with crisp solid background & top rule (never overlaps rows)
        let footer_top = h - s(36);
        canvas.fill_round_rect(1, footer_top, w - 2, s(35), 0.0, p.paper, 255);
        canvas.fill_round_rect(s(16), footer_top, w - s(32), 1, 0.0, p.rule, 220);
        canvas.draw_text_layered(
            tr.hotkeys_hint,
            RECT {
                left: s(12),
                top: footer_top + s(2),
                right: w - s(12),
                bottom: h - s(4),
            },
            font_sub,
            p.muted,
            210,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );

        DeleteObject(font_hdr);
        DeleteObject(font_title);
        DeleteObject(font_sub);
    });

    BitBlt(hdc, 0, 0, w, h, canvas.hdc, 0, 0, SRCCOPY);
}

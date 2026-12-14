//! Windows 11 style menu (WinUI MenuFlyout look): acrylic, rounded corners, Fluent icons.
//!
//! `show` works like TrackPopupMenu: it runs its own message loop and returns the chosen
//! item's id (0 = dismissed). The menu window never takes activation, so opening it from
//! the flyout keeps the flyout open, and keyboard input is handled in the loop.

use std::cell::RefCell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

use crate::ui;

/// A menu entry; `id == 0` is a separator.
#[derive(Clone)]
pub struct Item {
    pub id: u32,
    pub label: String,
    pub glyph: Option<char>,
}

impl Item {
    pub fn new(id: u32, label: &str, glyph: Option<char>) -> Self {
        Item { id, label: label.to_string(), glyph }
    }
    pub fn separator() -> Self {
        Item { id: 0, label: String::new(), glyph: None }
    }
}

struct State {
    items: Vec<Item>,
    checked: Option<u32>,
    hover: Option<usize>,
    rows: Vec<[f32; 4]>,
    theme: ui::Theme,
    acrylic: bool,
    result: Option<u32>,
}

thread_local! {
    static MENU: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    MENU.with(|m| m.try_borrow_mut().ok().and_then(|mut m| m.as_mut().map(f)))
}

fn finish(id: u32) {
    with(|s| s.result.get_or_insert(id).to_owned());
}

const MENU_A11Y: crate::a11y::Provider = crate::a11y::Provider {
    model: |_| {
        use crate::a11y::*;
        with(|st| Model {
            role: ROLE_MENUPOPUP,
            items: st
                .items
                .iter()
                .zip(st.rows.iter().chain(std::iter::repeat(&[0.0; 4])))
                .filter(|(i, _)| i.id != 0)
                .map(|(i, r)| Item {
                    name: i.label.clone(),
                    role: ROLE_MENUITEM,
                    state: STATE_FOCUSABLE | if st.checked == Some(i.id) { STATE_CHECKED } else { 0 },
                    action: Some("Execute"),
                    rect: [r[0] as i32, r[1] as i32, r[2] as i32, r[3] as i32],
                    ..Default::default()
                })
                .collect(),
            focus: st.hover.map(|h| st.items[..h].iter().filter(|i| i.id != 0).count()),
        })
    },
    invoke: |hwnd, k| {
        if let Some(id) = with(|st| st.items.iter().filter(|i| i.id != 0).nth(k).map(|i| i.id)).flatten() {
            finish(id);
            unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) }; // wake the menu loop
        }
    },
    select: |hwnd, k| {
        with(|st| st.hover = st.items.iter().enumerate().filter(|(_, i)| i.id != 0).nth(k).map(|(j, _)| j));
        unsafe { InvalidateRect(hwnd, null_mut(), 0) };
        notify_focus(hwnd);
    },
};

/// Tells screen readers which item is highlighted.
fn notify_focus(hwnd: HWND) {
    if let Some(k) = with(|st| st.hover.map(|h| st.items[..h].iter().filter(|i| i.id != 0).count())).flatten() {
        crate::a11y::notify(hwnd, crate::a11y::EVENT_FOCUS, Some(k));
    }
}

/// Where the menu goes (screen px).
pub enum Place {
    /// Context menu: top-left corner at the point, or bottom-left with `above`.
    Point { x: i32, y: i32, above: bool },
    /// Drop-down for a button: as wide as it, with the checked item over the button
    /// (like WinUI's ComboBox).
    Over(RECT),
}

/// Shows the menu and returns the chosen id (0 = dismissed). `keyboard`: highlight the
/// checked/first item at once.
#[allow(clippy::too_many_arguments)]
pub fn show(
    owner: HWND,
    place: Place,
    items: Vec<Item>,
    checked: Option<u32>,
    dark: bool,
    theme: ui::Theme,
    keyboard: bool,
) -> u32 {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        static REGISTER: std::sync::Once = std::sync::Once::new();
        REGISTER.call_once(|| {
            let mut wc: WNDCLASSEXW = std::mem::zeroed();
            wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
            wc.hInstance = hinst;
            wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
            wc.lpfnWndProc = Some(menu_proc);
            wc.lpszClassName = w!("BatteryTrayMenu");
            RegisterClassExW(&wc);
        });

        if MENU.with(|m| m.borrow().is_some()) {
            return 0; // one menu at a time
        }
        let first = items.iter().position(|i| i.id != 0);
        let checked_index = items.iter().position(|i| Some(i.id) == checked && i.id != 0);
        let (x, y) = match place {
            Place::Point { x, y, .. } => (x, y),
            Place::Over(r) => (r.left, r.top),
        };
        let hover = if keyboard { items.iter().position(|i| Some(i.id) == checked && i.id != 0).or(first) } else { None };
        MENU.with(|m| {
            *m.borrow_mut() =
                Some(State { items, checked, hover, rows: Vec::new(), theme, acrylic: false, result: None })
        });

        // From a visible window (the flyout) the menu must not take activation, or the
        // flyout would close; from the hidden tray window it activates itself instead.
        let owner_visible = IsWindowVisible(owner) != 0;
        let noactivate = if owner_visible { WS_EX_NOACTIVATE } else { 0 };
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | noactivate,
            w!("BatteryTrayMenu"),
            w!("Menu"),
            WS_POPUP | WS_THICKFRAME,
            x,
            y,
            1,
            1,
            owner,
            null_mut(),
            hinst,
            null_mut(),
        );
        if hwnd.is_null() {
            MENU.with(|m| m.borrow_mut().take());
            return 0;
        }
        let set = |attr: i32, v: i32| DwmSetWindowAttribute(hwnd, attr as _, &v as *const i32 as _, 4);
        set(DWMWA_USE_IMMERSIVE_DARK_MODE as i32, dark as i32);
        set(DWMWA_WINDOW_CORNER_PREFERENCE as i32, DWMWCP_ROUND as i32);
        set(DWMWA_BORDER_COLOR as i32, if dark { 0x00353535 } else { 0x00D4D4D4 });
        set(DWMWA_TRANSITIONS_FORCEDISABLED as i32, 1);
        let acrylic = set(DWMWA_SYSTEMBACKDROP_TYPE as i32, DWMSBT_TRANSIENTWINDOW as i32) == 0;
        let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        DwmExtendFrameIntoClientArea(hwnd, &m);
        with(|st| st.acrylic = acrylic);

        // Size from content, then keep it on the monitor.
        let s = GetDpiForWindow(hwnd) as f32 / 96.0;
        let (lw, lh) = with(|st| ui::menu_size(&st.items)).unwrap_or((120.0, 40.0));
        let min_w = if let Place::Over(r) = place { r.right - r.left } else { 0 };
        let (w, h) = (((lw * s).round() as i32).max(min_w), (lh * s).round() as i32);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut mi);
        let wa = mi.rcWork;
        let mut top = match place {
            Place::Point { above: true, .. } => y - h,
            Place::Point { .. } => {
                if y + h > wa.bottom { y - h } else { y }
            }
            Place::Over(r) => {
                // Centre the checked (or first) item on the button.
                let k = checked_index.or(first).unwrap_or(0);
                let off = with(|st| ui::menu_item_center(&st.items, k)).unwrap_or(0.0);
                (r.top + r.bottom) / 2 - (off * s).round() as i32
            }
        };
        top = top.clamp(wa.top, (wa.bottom - h).max(wa.top));
        let left = x.clamp(wa.left, (wa.right - w).max(wa.left));

        // Paint before the compositor shows anything (no empty-frame flash).
        let cloak = |on: i32| DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as _, &on as *const i32 as _, 4);
        cloak(1);
        SetWindowPos(hwnd, HWND_TOPMOST, left, top, w, h, SWP_NOACTIVATE | SWP_FRAMECHANGED);
        if owner_visible {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
        }
        SendMessageW(hwnd, WM_NCACTIVATE, 1, 0); // draw the backdrop as active
        UpdateWindow(hwnd);
        DwmFlush();
        cloak(0);
        SetTimer(hwnd, 1, 100, None);
        crate::a11y::notify(hwnd, crate::a11y::EVENT_MENUPOPUPSTART, None);
        notify_focus(hwnd);

        // Modal loop, like TrackPopupMenu.
        let mut msg: MSG = std::mem::zeroed();
        while with(|st| st.result.is_none()).unwrap_or(false) {
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                PostQuitMessage(msg.wParam as i32);
                break;
            }
            match msg.message {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    key(hwnd, msg.wParam as u16);
                    continue;
                }
                WM_KEYUP | WM_SYSKEYUP | WM_CHAR | WM_SYSCHAR => continue,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN
                    if msg.hwnd != hwnd =>
                {
                    finish(0); // click outside: dismiss and swallow the click
                    continue;
                }
                _ => {}
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        crate::a11y::notify(hwnd, crate::a11y::EVENT_MENUPOPUPEND, None);
        cloak(1);
        DestroyWindow(hwnd);
        MENU.with(|m| m.borrow_mut().take()).and_then(|st| st.result).unwrap_or(0)
    }
}

fn key(hwnd: HWND, vk: u16) {
    let selectable: Vec<usize> =
        with(|st| st.items.iter().enumerate().filter(|(_, i)| i.id != 0).map(|(k, _)| k).collect()).unwrap_or_default();
    if selectable.is_empty() {
        finish(0);
        return;
    }
    let cur = with(|st| st.hover).flatten().and_then(|h| selectable.iter().position(|&k| k == h));
    let n = selectable.len();
    let new = match vk {
        VK_DOWN | VK_TAB => Some(cur.map_or(0, |c| (c + 1) % n)),
        VK_UP => Some(cur.map_or(n - 1, |c| (c + n - 1) % n)),
        VK_HOME => Some(0),
        VK_END => Some(n - 1),
        VK_RETURN | VK_SPACE => {
            if let Some(id) = with(|st| st.hover.map(|h| st.items[h].id)).flatten() {
                finish(id);
            }
            None
        }
        VK_ESCAPE | VK_MENU | VK_F10 | VK_LEFT => {
            finish(0);
            None
        }
        _ => None,
    };
    if let Some(i) = new {
        with(|st| st.hover = Some(selectable[i]));
        unsafe { InvalidateRect(hwnd, null_mut(), 0) };
        notify_focus(hwnd);
    }
}

fn row_at(st: &State, lparam: LPARAM) -> Option<usize> {
    let x = (lparam & 0xFFFF) as i16 as f32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
    st.rows.iter().position(|r| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).filter(|&k| st.items[k].id != 0)
}

unsafe extern "system" fn menu_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE if wparam != 0 => return 0,
            WM_NCHITTEST => return HTCLIENT as LRESULT,
            WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, 1, lparam),
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_GETOBJECT => {
                if let Some(r) = crate::a11y::get_object(hwnd, wparam, lparam, MENU_A11Y) {
                    return r;
                }
            }
            WM_ACTIVATE if (wparam & 0xFFFF) as u32 == WA_INACTIVE => finish(0),
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                paint(hwnd);
                return 0;
            }
            WM_TIMER => {
                // Another app came to the front (e.g. the user clicked elsewhere), or the
                // owner went away: dismiss.
                let fg = GetForegroundWindow();
                let owner = GetWindow(hwnd, GW_OWNER);
                if owner.is_null() || IsWindow(owner) == 0 || (fg != owner && fg != hwnd) {
                    finish(0);
                }
                return 0;
            }
            WM_DESTROY => {
                finish(0); // e.g. destroyed together with its owner
            }
            WM_MOUSEMOVE => {
                let changed = with(|st| {
                    let h = row_at(st, lparam);
                    let changed = h.is_some() && st.hover != h;
                    if h.is_some() {
                        st.hover = h;
                    }
                    changed
                });
                if changed == Some(true) {
                    InvalidateRect(hwnd, null_mut(), 0);
                }
                return 0;
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if let Some(id) = with(|st| row_at(st, lparam).map(|k| st.items[k].id)).flatten() {
                    finish(id);
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let (w, h) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
        let s = GetDpiForWindow(hwnd) as f32 / 96.0;
        let pixels = with(|st| {
            let mut c = ui::Canvas::new(w as usize, h as usize);
            st.rows = ui::render_menu(&mut c, s, &st.theme, st.acrylic, &st.items, st.checked, st.hover);
            c.to_bgra_premul()
        });
        if let Some(pixels) = pixels {
            crate::blit_bgra(hdc, w, h, &pixels);
        }
        EndPaint(hwnd, &ps);
    }
}

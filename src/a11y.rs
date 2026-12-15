//! Screen-reader support: a hand-written MSAA `IAccessible` for the app's custom-drawn
//! windows (flyout, menus). Windows bridges it to UI Automation, so Narrator, NVDA and
//! JAWS can read and operate every control.
//!
//! A window answers `WM_GETOBJECT` with [`get_object`], giving a [`Provider`] that builds
//! a [`Model`] snapshot on demand. Each focusable control is a simple child element.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::GUID;

pub const ROLE_MENUPOPUP: u32 = 11;
pub const ROLE_MENUITEM: u32 = 12;
pub const ROLE_PANE: u32 = 16;
pub const ROLE_GRAPHIC: u32 = 40;
pub const ROLE_STATICTEXT: u32 = 41;
pub const ROLE_PUSHBUTTON: u32 = 43;
pub const ROLE_CHECKBUTTON: u32 = 44;
pub const ROLE_COMBOBOX: u32 = 46;

pub const STATE_FOCUSED: u32 = 0x4;
pub const STATE_PRESSED: u32 = 0x8;
pub const STATE_CHECKED: u32 = 0x10;
pub const STATE_READONLY: u32 = 0x40;
pub const STATE_EXPANDED: u32 = 0x200;
pub const STATE_COLLAPSED: u32 = 0x400;
pub const STATE_OFFSCREEN: u32 = 0x10000;
pub const STATE_FOCUSABLE: u32 = 0x100000;
pub const STATE_HASPOPUP: u32 = 0x40000000;

pub const EVENT_MENUPOPUPSTART: u32 = 0x0006;
pub const EVENT_MENUPOPUPEND: u32 = 0x0007;
pub const EVENT_FOCUS: u32 = 0x8005;
pub const EVENT_STATECHANGE: u32 = 0x800A;
pub const EVENT_NAMECHANGE: u32 = 0x800C;
pub const EVENT_REORDER: u32 = 0x8004;
const OBJID_CLIENT: i32 = -4;
const OBJID_WINDOW: i32 = 0;

/// One element of a window.
#[derive(Clone, Default)]
pub struct Item {
    pub name: String,
    pub role: u32,
    pub state: u32,
    pub value: Option<String>,
    pub description: Option<String>,
    /// Default action's name ("Press"); None for static content.
    pub action: Option<&'static str>,
    /// Client rectangle, physical px: x, y, w, h.
    pub rect: [i32; 4],
}

#[derive(Clone)]
pub struct Model {
    pub role: u32,
    pub items: Vec<Item>,
    /// Focused item index.
    pub focus: Option<usize>,
}

#[derive(Clone, Copy)]
pub struct Provider {
    pub model: fn(HWND) -> Option<Model>,
    /// Runs item `i`'s default action (should post, not run inline).
    pub invoke: fn(HWND, usize),
    /// Moves keyboard focus to item `i`.
    pub select: fn(HWND, usize),
}

/// Fires a WinEvent for `child` (None = the window's client object).
pub fn notify(hwnd: HWND, event: u32, child: Option<usize>) {
    unsafe { NotifyWinEvent(event, hwnd, OBJID_CLIENT, child.map_or(0, |c| c as i32 + 1)) };
}

/// The answer to WM_GETOBJECT, or None to pass it to DefWindowProc.
pub fn get_object(hwnd: HWND, wparam: WPARAM, lparam: LPARAM, provider: Provider) -> Option<LRESULT> {
    if lparam as i32 != OBJID_CLIENT {
        return None;
    }
    let acc = Box::into_raw(Box::new(Acc { vtbl: &VTBL, refs: AtomicU32::new(1), hwnd, provider }));
    let r = unsafe { LresultFromObject(&IID_IACCESSIBLE, wparam, acc as *mut c_void) };
    unsafe { release(acc) };
    Some(r)
}

// ------------------------------------------------------------------ COM ---

type Hr = i32;
const S_OK: Hr = 0;
const S_FALSE: Hr = 1;
const E_NOINTERFACE: Hr = 0x80004002u32 as i32;
const E_NOTIMPL: Hr = 0x80004001u32 as i32;
const E_INVALIDARG: Hr = 0x80070057u32 as i32;
const E_POINTER: Hr = 0x80004003u32 as i32;
const DISP_E_MEMBERNOTFOUND: Hr = 0x80020003u32 as i32;
const RPC_E_DISCONNECTED: Hr = 0x80010108u32 as i32;
const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_DISPATCH: u16 = 9;

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const IID_IDISPATCH: GUID = GUID::from_u128(0x00020400_0000_0000_c000_000000000046);
const IID_IACCESSIBLE: GUID = GUID::from_u128(0x618736e0_3c3d_11cf_810c_00aa00389b71);

#[link(name = "oleacc")]
unsafe extern "system" {
    fn LresultFromObject(riid: *const GUID, wparam: WPARAM, punk: *mut c_void) -> LRESULT;
    fn AccessibleObjectFromWindow(hwnd: HWND, id: i32, riid: *const GUID, ppv: *mut *mut c_void) -> Hr;
}
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> Hr;
}

/// Accessibility objects are handed out from this thread: it must be a COM STA.
pub fn init_thread() {
    const COINIT_APARTMENTTHREADED: u32 = 2;
    unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
}

#[link(name = "oleaut32")]
unsafe extern "system" {
    fn SysAllocStringLen(s: *const u16, len: u32) -> *mut u16;
}
#[link(name = "user32")]
unsafe extern "system" {
    fn NotifyWinEvent(event: u32, hwnd: HWND, id_object: i32, id_child: i32);
}

/// VARIANT (24 bytes on x64): only VT_EMPTY / VT_I4 / VT_DISPATCH are used.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    vt: u16,
    r: [u16; 3],
    val: [usize; 2],
}

impl Variant {
    fn i4(v: i32) -> Self {
        Variant { vt: VT_I4, r: [0; 3], val: [v as u32 as usize, 0] }
    }
    fn empty() -> Self {
        Variant { vt: VT_EMPTY, r: [0; 3], val: [0, 0] }
    }
    fn child(&self) -> Option<i32> {
        (self.vt == VT_I4).then_some(self.val[0] as u32 as i32)
    }
}

#[repr(C)]
struct Acc {
    vtbl: &'static Vtbl,
    refs: AtomicU32,
    hwnd: HWND,
    provider: Provider,
}

type This = *mut Acc;

#[repr(C)]
struct Vtbl {
    query_interface: unsafe extern "system" fn(This, *const GUID, *mut *mut c_void) -> Hr,
    add_ref: unsafe extern "system" fn(This) -> u32,
    release: unsafe extern "system" fn(This) -> u32,
    get_type_info_count: unsafe extern "system" fn(This, *mut u32) -> Hr,
    get_type_info: unsafe extern "system" fn(This, u32, u32, *mut *mut c_void) -> Hr,
    get_ids_of_names: unsafe extern "system" fn(This, *const GUID, *const *const u16, u32, u32, *mut i32) -> Hr,
    invoke: unsafe extern "system" fn(This, i32, *const GUID, u32, u16, *mut c_void, *mut c_void, *mut c_void, *mut u32) -> Hr,
    get_acc_parent: unsafe extern "system" fn(This, *mut *mut c_void) -> Hr,
    get_acc_child_count: unsafe extern "system" fn(This, *mut i32) -> Hr,
    get_acc_child: unsafe extern "system" fn(This, Variant, *mut *mut c_void) -> Hr,
    get_acc_name: unsafe extern "system" fn(This, Variant, *mut *mut u16) -> Hr,
    get_acc_value: unsafe extern "system" fn(This, Variant, *mut *mut u16) -> Hr,
    get_acc_description: unsafe extern "system" fn(This, Variant, *mut *mut u16) -> Hr,
    get_acc_role: unsafe extern "system" fn(This, Variant, *mut Variant) -> Hr,
    get_acc_state: unsafe extern "system" fn(This, Variant, *mut Variant) -> Hr,
    get_acc_help: unsafe extern "system" fn(This, Variant, *mut *mut u16) -> Hr,
    get_acc_help_topic: unsafe extern "system" fn(This, *mut *mut u16, Variant, *mut i32) -> Hr,
    get_acc_keyboard_shortcut: unsafe extern "system" fn(This, Variant, *mut *mut u16) -> Hr,
    get_acc_focus: unsafe extern "system" fn(This, *mut Variant) -> Hr,
    get_acc_selection: unsafe extern "system" fn(This, *mut Variant) -> Hr,
    get_acc_default_action: unsafe extern "system" fn(This, Variant, *mut *mut u16) -> Hr,
    acc_select: unsafe extern "system" fn(This, i32, Variant) -> Hr,
    acc_location: unsafe extern "system" fn(This, *mut i32, *mut i32, *mut i32, *mut i32, Variant) -> Hr,
    acc_navigate: unsafe extern "system" fn(This, i32, Variant, *mut Variant) -> Hr,
    acc_hit_test: unsafe extern "system" fn(This, i32, i32, *mut Variant) -> Hr,
    acc_do_default_action: unsafe extern "system" fn(This, Variant) -> Hr,
    put_acc_name: unsafe extern "system" fn(This, Variant, *mut u16) -> Hr,
    put_acc_value: unsafe extern "system" fn(This, Variant, *mut u16) -> Hr,
}

static VTBL: Vtbl = Vtbl {
    query_interface,
    add_ref,
    release,
    get_type_info_count,
    get_type_info,
    get_ids_of_names,
    invoke,
    get_acc_parent,
    get_acc_child_count,
    get_acc_child,
    get_acc_name,
    get_acc_value,
    get_acc_description,
    get_acc_role,
    get_acc_state,
    get_acc_help,
    get_acc_help_topic,
    get_acc_keyboard_shortcut,
    get_acc_focus,
    get_acc_selection,
    get_acc_default_action,
    acc_select,
    acc_location,
    acc_navigate,
    acc_hit_test,
    acc_do_default_action,
    put_acc_name,
    put_acc_value,
};

unsafe extern "system" fn query_interface(this: This, riid: *const GUID, ppv: *mut *mut c_void) -> Hr {
    unsafe {
        if ppv.is_null() {
            return E_POINTER;
        }
        let iid = &*riid;
        let eq = |g: &GUID| g.data1 == iid.data1 && g.data2 == iid.data2 && g.data3 == iid.data3 && g.data4 == iid.data4;
        if eq(&IID_IUNKNOWN) || eq(&IID_IDISPATCH) || eq(&IID_IACCESSIBLE) {
            add_ref(this);
            *ppv = this as *mut c_void;
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}
unsafe extern "system" fn add_ref(this: This) -> u32 {
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}
unsafe extern "system" fn release(this: This) -> u32 {
    unsafe {
        let n = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if n == 0 {
            drop(Box::from_raw(this));
        }
        n
    }
}
unsafe extern "system" fn get_type_info_count(_: This, n: *mut u32) -> Hr {
    unsafe { *n = 0 };
    S_OK
}
unsafe extern "system" fn get_type_info(_: This, _: u32, _: u32, _: *mut *mut c_void) -> Hr {
    E_NOTIMPL
}
unsafe extern "system" fn get_ids_of_names(_: This, _: *const GUID, _: *const *const u16, _: u32, _: u32, _: *mut i32) -> Hr {
    E_NOTIMPL
}
#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn invoke(
    _: This,
    _: i32,
    _: *const GUID,
    _: u32,
    _: u16,
    _: *mut c_void,
    _: *mut c_void,
    _: *mut c_void,
    _: *mut u32,
) -> Hr {
    E_NOTIMPL
}

fn bstr(s: &str) -> *mut u16 {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe { SysAllocStringLen(w.as_ptr(), w.len() as u32) }
}

/// Element addressed by a VARIANT child id: Ok(None) = the window itself.
enum Who {
    Root(Model),
    Child(Model, usize),
}

fn resolve(this: This, child: Variant) -> Result<Who, Hr> {
    let acc = unsafe { &*this };
    if unsafe { IsWindow(acc.hwnd) } == 0 {
        return Err(RPC_E_DISCONNECTED);
    }
    let model = (acc.provider.model)(acc.hwnd).ok_or(RPC_E_DISCONNECTED)?;
    match child.child() {
        Some(0) => Ok(Who::Root(model)),
        Some(c) if c > 0 && (c as usize) <= model.items.len() => Ok(Who::Child(model, c as usize - 1)),
        _ => Err(E_INVALIDARG),
    }
}

/// Writes a string out-parameter; S_FALSE with null when there is none.
fn out_str(out: *mut *mut u16, s: Option<&str>) -> Hr {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = s.map_or(std::ptr::null_mut(), bstr) };
    if s.is_some() { S_OK } else { S_FALSE }
}

fn window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe extern "system" fn get_acc_parent(this: This, out: *mut *mut c_void) -> Hr {
    unsafe { AccessibleObjectFromWindow((*this).hwnd, OBJID_WINDOW, &IID_IDISPATCH, out) }
}
unsafe extern "system" fn get_acc_child_count(this: This, out: *mut i32) -> Hr {
    match resolve(this, Variant::i4(0)) {
        Ok(Who::Root(m)) => {
            unsafe { *out = m.items.len() as i32 };
            S_OK
        }
        Ok(_) => S_OK,
        Err(e) => e,
    }
}
unsafe extern "system" fn get_acc_child(this: This, child: Variant, out: *mut *mut c_void) -> Hr {
    unsafe { *out = std::ptr::null_mut() };
    match resolve(this, child) {
        Ok(_) => S_FALSE, // children are simple elements of this object
        Err(e) => e,
    }
}
unsafe extern "system" fn get_acc_name(this: This, child: Variant, out: *mut *mut u16) -> Hr {
    match resolve(this, child) {
        Ok(Who::Root(_)) => out_str(out, Some(&window_text(unsafe { (*this).hwnd }))),
        Ok(Who::Child(m, i)) => out_str(out, Some(&m.items[i].name)),
        Err(e) => e,
    }
}
unsafe extern "system" fn get_acc_value(this: This, child: Variant, out: *mut *mut u16) -> Hr {
    match resolve(this, child) {
        Ok(Who::Child(m, i)) if m.items[i].value.is_some() => out_str(out, m.items[i].value.as_deref()),
        Ok(_) => {
            unsafe { *out = std::ptr::null_mut() };
            DISP_E_MEMBERNOTFOUND
        }
        Err(e) => e,
    }
}
unsafe extern "system" fn get_acc_description(this: This, child: Variant, out: *mut *mut u16) -> Hr {
    match resolve(this, child) {
        Ok(Who::Child(m, i)) => out_str(out, m.items[i].description.as_deref()),
        Ok(_) => out_str(out, None),
        Err(e) => e,
    }
}
unsafe extern "system" fn get_acc_role(this: This, child: Variant, out: *mut Variant) -> Hr {
    match resolve(this, child) {
        Ok(Who::Root(m)) => unsafe { *out = Variant::i4(m.role as i32) },
        Ok(Who::Child(m, i)) => unsafe { *out = Variant::i4(m.items[i].role as i32) },
        Err(e) => return e,
    }
    S_OK
}
unsafe extern "system" fn get_acc_state(this: This, child: Variant, out: *mut Variant) -> Hr {
    match resolve(this, child) {
        Ok(Who::Root(_)) => unsafe { *out = Variant::i4(0) },
        Ok(Who::Child(m, i)) => {
            let mut st = m.items[i].state;
            if m.focus == Some(i) {
                st |= STATE_FOCUSED;
            }
            unsafe { *out = Variant::i4(st as i32) }
        }
        Err(e) => return e,
    }
    S_OK
}
unsafe extern "system" fn get_acc_help(_: This, _: Variant, out: *mut *mut u16) -> Hr {
    out_str(out, None)
}
unsafe extern "system" fn get_acc_help_topic(_: This, file: *mut *mut u16, _: Variant, topic: *mut i32) -> Hr {
    unsafe {
        if !topic.is_null() {
            *topic = 0;
        }
    }
    out_str(file, None)
}
unsafe extern "system" fn get_acc_keyboard_shortcut(_: This, _: Variant, out: *mut *mut u16) -> Hr {
    out_str(out, None)
}
unsafe extern "system" fn get_acc_focus(this: This, out: *mut Variant) -> Hr {
    match resolve(this, Variant::i4(0)) {
        Ok(Who::Root(m)) => {
            unsafe { *out = Variant::i4(m.focus.map_or(0, |f| f as i32 + 1)) };
            S_OK
        }
        Ok(_) => S_OK,
        Err(e) => e,
    }
}
unsafe extern "system" fn get_acc_selection(_: This, out: *mut Variant) -> Hr {
    unsafe { *out = Variant::empty() };
    S_FALSE
}
unsafe extern "system" fn get_acc_default_action(this: This, child: Variant, out: *mut *mut u16) -> Hr {
    match resolve(this, child) {
        Ok(Who::Child(m, i)) if m.items[i].action.is_some() => out_str(out, m.items[i].action),
        Ok(_) => {
            unsafe { *out = std::ptr::null_mut() };
            DISP_E_MEMBERNOTFOUND
        }
        Err(e) => e,
    }
}
unsafe extern "system" fn acc_select(this: This, flags: i32, child: Variant) -> Hr {
    const SELFLAG_TAKEFOCUS: i32 = 1;
    match resolve(this, child) {
        Ok(Who::Child(_, i)) if flags & SELFLAG_TAKEFOCUS != 0 => {
            let acc = unsafe { &*this };
            (acc.provider.select)(acc.hwnd, i);
            S_OK
        }
        Ok(_) => S_FALSE,
        Err(e) => e,
    }
}
unsafe extern "system" fn acc_location(this: This, x: *mut i32, y: *mut i32, w: *mut i32, h: *mut i32, child: Variant) -> Hr {
    let hwnd = unsafe { (*this).hwnd };
    let r = match resolve(this, child) {
        Ok(Who::Root(_)) => {
            let mut rc: RECT = unsafe { std::mem::zeroed() };
            unsafe { GetWindowRect(hwnd, &mut rc) };
            [rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top]
        }
        Ok(Who::Child(m, i)) => {
            let r = m.items[i].rect;
            let mut p = POINT { x: r[0], y: r[1] };
            unsafe { ClientToScreen(hwnd, &mut p) };
            [p.x, p.y, r[2], r[3]]
        }
        Err(e) => return e,
    };
    unsafe {
        (*x, *y, *w, *h) = (r[0], r[1], r[2], r[3]);
    }
    S_OK
}
unsafe extern "system" fn acc_navigate(this: This, dir: i32, start: Variant, out: *mut Variant) -> Hr {
    const UP: i32 = 1;
    const DOWN: i32 = 2;
    const LEFT: i32 = 3;
    const RIGHT: i32 = 4;
    const NEXT: i32 = 5;
    const PREVIOUS: i32 = 6;
    const FIRSTCHILD: i32 = 7;
    const LASTCHILD: i32 = 8;
    let target = match resolve(this, start) {
        Ok(Who::Root(m)) => match dir {
            FIRSTCHILD if !m.items.is_empty() => Some(0),
            LASTCHILD if !m.items.is_empty() => Some(m.items.len() - 1),
            _ => None,
        },
        Ok(Who::Child(m, i)) => match dir {
            NEXT | DOWN | RIGHT if i + 1 < m.items.len() => Some(i + 1),
            PREVIOUS | UP | LEFT if i > 0 => Some(i - 1),
            _ => None,
        },
        Err(e) => return e,
    };
    unsafe { *out = target.map_or(Variant::empty(), |t| Variant::i4(t as i32 + 1)) };
    if target.is_some() { S_OK } else { S_FALSE }
}
unsafe extern "system" fn acc_hit_test(this: This, x: i32, y: i32, out: *mut Variant) -> Hr {
    let hwnd = unsafe { (*this).hwnd };
    let Ok(Who::Root(m)) = resolve(this, Variant::i4(0)) else { return RPC_E_DISCONNECTED };
    let mut rc: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetWindowRect(hwnd, &mut rc) };
    if x < rc.left || x >= rc.right || y < rc.top || y >= rc.bottom {
        unsafe { *out = Variant::empty() };
        return S_FALSE;
    }
    let mut p = POINT { x, y };
    unsafe { windows_sys::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p) };
    let hit = m.items.iter().rposition(|it| {
        let r = it.rect;
        it.state & STATE_OFFSCREEN == 0 && p.x >= r[0] && p.x < r[0] + r[2] && p.y >= r[1] && p.y < r[1] + r[3]
    });
    unsafe { *out = Variant::i4(hit.map_or(0, |h| h as i32 + 1)) };
    S_OK
}
unsafe extern "system" fn acc_do_default_action(this: This, child: Variant) -> Hr {
    match resolve(this, child) {
        Ok(Who::Child(m, i)) if m.items[i].action.is_some() => {
            let acc = unsafe { &*this };
            (acc.provider.invoke)(acc.hwnd, i);
            S_OK
        }
        Ok(_) => DISP_E_MEMBERNOTFOUND,
        Err(e) => e,
    }
}
unsafe extern "system" fn put_acc_name(_: This, _: Variant, _: *mut u16) -> Hr {
    E_NOTIMPL
}
unsafe extern "system" fn put_acc_value(_: This, _: Variant, _: *mut u16) -> Hr {
    E_NOTIMPL
}

// Keep the unused VT_DISPATCH name documented for readers of the VARIANT layout.
const _: u16 = VT_DISPATCH;


use crate::config::log;
use crate::sys::wide;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BI_RGB, DIB_RGB_COLORS};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

mod menu;

pub(crate) use menu::Palette as MenuPalette;

const CLASS: &str = "yamusic_rs_tray";
const WM_TRAY: u32 = WM_APP + 1;
const WM_WAKE: u32 = WM_APP + 2;
const RETRY_TIMER: usize = 1;
const RETRY_MS: u32 = 2000;
const RETRY_MAX: u32 = 30;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Toggle,
    Show,
    PlayPause,
    Prev,
    Next,
    Updates,
    Terms,
    Recommendations,
    Support,
    Quit,
}

pub struct MenuState {
    pub minimized: bool,
    pub playing: bool,
    pub can_prev: bool,
    pub can_next: bool,
}

struct Tray {
    hwnd: HWND,
    icon: HICON,
    themed_icon: Cell<HICON>,
    menu_palette: Cell<Option<MenuPalette>>,
    taskbar_created: u32,
    failed: Cell<u32>,
    on_event: Rc<dyn Fn(Event)>,
    state: Box<dyn Fn() -> MenuState>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

fn load_icon() -> HICON {
    crate::sys::app_icon(unsafe { GetSystemMetrics(SM_CXSMICON) })
}

fn notify_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icon;
    let tip = wide(env!("APP_NAME"));
    for (d, s) in nid.szTip.iter_mut().zip(tip.iter().take(127)) {
        *d = *s;
    }
    nid
}

impl Tray {
    fn current_icon(&self) -> HICON {
        let themed = self.themed_icon.get();
        if themed.is_null() { self.icon } else { themed }
    }

    fn add_icon(&self) {
        let nid = notify_data(self.hwnd, self.current_icon());
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &nid) != 0 || Shell_NotifyIconW(NIM_MODIFY, &nid) != 0 {
                KillTimer(self.hwnd, RETRY_TIMER);
                if self.failed.replace(0) > 0 {
                    log("значок в трее добавлен");
                }
                return;
            }
            let failed = self.failed.get() + 1;
            self.failed.set(failed);
            if failed == 1 {
                log(format!("значок в трее не добавлен: {}", std::io::Error::last_os_error()));
            }
            if failed < RETRY_MAX {
                SetTimer(self.hwnd, RETRY_TIMER, RETRY_MS, None);
            } else {
                log(format!("значок в трее не добавлен и с {failed}-й попытки"));
                KillTimer(self.hwnd, RETRY_TIMER);
                self.failed.set(0);
            }
        }
    }
}

fn allow_message(hwnd: HWND, msg: u32) {
    if unsafe { ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, null_mut()) } == 0 {
        log(format!("фильтр сообщений трея: {}", std::io::Error::last_os_error()));
    }
}

pub fn install(on_event: impl Fn(Event) + 'static, state: impl Fn() -> MenuState + 'static) {
    unsafe {
        let inst = GetModuleHandleW(null());
        let class = wide(CLASS);
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
        if hwnd.is_null() {
            log(format!("окно трея: {}", std::io::Error::last_os_error()));
            return;
        }
        let icon = load_icon();
        let msg = wide("TaskbarCreated");
        let taskbar_created = RegisterWindowMessageW(msg.as_ptr());
        allow_message(hwnd, WM_TRAY);
        allow_message(hwnd, taskbar_created);
        let tray = Tray { hwnd, icon, themed_icon: Cell::new(null_mut()), menu_palette: Cell::new(None), taskbar_created, failed: Cell::new(0), on_event: Rc::new(on_event), state: Box::new(state) };
        tray.add_icon();
        TRAY.with(|t| *t.borrow_mut() = Some(tray));
    }
}

pub fn set_icon(render: impl FnOnce(u32) -> Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>>) {
    TRAY.with(|slot| {
        let slot = slot.borrow();
        let Some(tray) = slot.as_ref() else { return };
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 128);
        let Some(pixels) = render(size as u32) else { return };
        if pixels.width() != size as u32 || pixels.height() != size as u32 { return; }
        let icon = rgba_icon(size, pixels.as_bytes());
        if icon.is_null() { return; }
        let previous = tray.themed_icon.replace(icon);
        let nid = notify_data(tray.hwnd, icon);
        unsafe {
            if Shell_NotifyIconW(NIM_MODIFY, &nid) == 0 {
                tray.add_icon();
            }
            if !previous.is_null() {
                DestroyIcon(previous);
            }
        }
    });
}

fn rgba_icon(size: i32, pixels: &[u8]) -> HICON {
    unsafe {
        let mut info: BITMAPINFO = std::mem::zeroed();
        let header = &mut info.bmiHeader;
        header.biSize = std::mem::size_of_val(header) as u32;
        header.biWidth = size;
        header.biHeight = -size;
        header.biPlanes = 1;
        header.biBitCount = 32;
        header.biCompression = BI_RGB;
        let mut bits = null_mut();
        let color = CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if color.is_null() { return null_mut(); }
        let target = std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixels.len());
        for (&[r, g, b, a], dst) in pixels.as_chunks::<4>().0.iter().zip(target.as_chunks_mut::<4>().0) {
            *dst = [b, g, r, a];
        }
        let zero_mask = vec![0u8; (size as usize).div_ceil(16) * 2 * size as usize];
        let mask = CreateBitmap(size, size, 1, 1, zero_mask.as_ptr().cast());
        let icon = if mask.is_null() {
            null_mut()
        } else {
            let icon = CreateIconIndirect(&ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color });
            DeleteObject(mask);
            icon
        };
        DeleteObject(color);
        icon
    }
}

pub fn remove() {
    let Some(t) = TRAY.with(|t| t.borrow_mut().take()) else { return };
    let nid = notify_data(t.hwnd, t.icon);
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &nid);
        DestroyWindow(t.hwnd);
        let themed = t.themed_icon.get();
        if !themed.is_null() { DestroyIcon(themed); }
    }
}

pub fn wake_existing() -> bool {
    let class = wide(CLASS);
    unsafe {
        let h = FindWindowW(class.as_ptr(), null());
        if h.is_null() {
            return false;
        }
        PostMessageW(h, WM_WAKE, 0, 0);
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX);
        true
    }
}

pub fn emit(e: Event) {
    let _ = slint::invoke_from_event_loop(move || {
        let f = TRAY.with(|t| t.borrow().as_ref().map(|t| t.on_event.clone()));
        if let Some(f) = f {
            f(e);
        }
    });
}

pub(crate) fn set_menu_palette(palette: MenuPalette) {
    TRAY.with(|tray| {
        if let Some(tray) = tray.borrow().as_ref() {
            tray.menu_palette.set(Some(palette));
        }
    });
}

fn show_menu(hwnd: HWND) {
    let Some((s, palette)) = TRAY.with(|t| t.borrow().as_ref().map(|t| ((t.state)(), t.menu_palette.get()))) else { return };
    let tr = crate::i18n::tr;
    use menu::Item::{Action, Separator, Submenu};
    let items = [
        Action(1, tr(if s.minimized { "Развернуть" } else { "Свернуть" }), true),
        Action(2, tr("Проверить обновления"), true),
        Separator,
        Action(3, tr(if s.playing { "Пауза" } else { "Воспроизведение" }), true),
        Action(4, tr("Предыдущая песня"), s.can_prev),
        Action(5, tr("Следующая песня"), s.can_next),
        Separator,
        Submenu(tr("О приложении"), vec![
            Action(6, tr("Пользовательское соглашение"), true),
            Action(7, tr("Правила рекомендаций"), true),
            Action(8, tr("Чат с поддержкой"), true),
        ]),
        Separator,
        Action(9, tr("Закрыть приложение"), true),
    ];
    let event = match menu::show(hwnd, palette, &items) {
        1 => Event::Toggle,
        2 => Event::Updates,
        3 => Event::PlayPause,
        4 => Event::Prev,
        5 => Event::Next,
        6 => Event::Terms,
        7 => Event::Recommendations,
        8 => Event::Support,
        9 => Event::Quit,
        _ => return,
    };
    emit(event);
}

fn add_again() {
    TRAY.with(|t| {
        if let Ok(t) = t.try_borrow() {
            t.iter().for_each(Tray::add_icon);
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match lp as u32 {
                WM_LBUTTONUP => emit(Event::Toggle),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                _ => {}
            }
            0
        }
        WM_WAKE => {
            emit(Event::Show);
            0
        }
        WM_TIMER if wp == RETRY_TIMER => {
            add_again();
            0
        }
        WM_MEASUREITEM if menu::measure(hwnd, lp) => 1,
        WM_DRAWITEM if menu::draw(lp) => 1,
        _ => {
            if TRAY.with(|t| t.borrow().as_ref().is_some_and(|t| t.taskbar_created == msg && msg != 0)) {
                add_again();
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

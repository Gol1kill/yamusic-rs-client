
use std::cell::RefCell;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW, MSAAMENUINFO, MSAA_MENU_SIG};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_GRAYED, ODS_SELECTED, ODT_MENU};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::sys::wide;

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    surface: COLORREF,
    text: COLORREF,
    hover: COLORREF,
    dim: COLORREF,
    divider: COLORREF,
}

impl Palette {
    pub(crate) fn new(surface: slint::Color, text: slint::Color, hover: slint::Color, dim: slint::Color, divider: slint::Color) -> Self {
        fn rgb(c: slint::Color) -> COLORREF {
            u32::from(c.red()) | (u32::from(c.green()) << 8) | (u32::from(c.blue()) << 16)
        }
        Self { surface: rgb(surface), text: rgb(text), hover: rgb(hover), dim: rgb(dim), divider: rgb(divider) }
    }
}

pub(super) enum Item {
    Action(u32, String, bool),
    Separator,
    Submenu(String, Vec<Item>),
}

struct Row {
    text: Vec<u16>,
    accessible: Box<MSAAMENUINFO>,
}

struct Visuals {
    colors: Palette,
    dpi: i32,
    font: HFONT,
    background: HBRUSH,
    highlight: HBRUSH,
    divider: HBRUSH,
    rows: Vec<Row>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Visuals>> = const { RefCell::new(None) };
}

impl Visuals {
    fn new(hwnd: HWND, colors: Palette) -> Option<Self> {
        unsafe {
            let mut contrast = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, dwFlags: 0, lpszDefaultScheme: null_mut() };
            if SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, (&mut contrast as *mut HIGHCONTRASTW).cast(), 0) != 0
                && contrast.dwFlags & HCF_HIGHCONTRASTON != 0 {
                return None;
            }
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let name = wide("Segoe UI");
            let font = CreateFontW(-scale(dpi, 15), 0, 0, 0, FW_NORMAL as i32, 0, 0, 0,
                u32::from(DEFAULT_CHARSET), 0, 0, u32::from(CLEARTYPE_QUALITY), 0, name.as_ptr());
            let visual = Self {
                colors, dpi, font,
                background: CreateSolidBrush(colors.surface),
                highlight: CreateSolidBrush(colors.hover),
                divider: CreateSolidBrush(colors.divider),
                rows: Vec::new(),
            };
            (![visual.font, visual.background, visual.highlight, visual.divider].iter().any(|h| h.is_null())).then_some(visual)
        }
    }

    fn row_data(&mut self, mut text: Vec<u16>) -> usize {
        let accessible = Box::new(MSAAMENUINFO {
            dwMSAASignature: MSAA_MENU_SIG as u32,
            cchWText: text.len().saturating_sub(1) as u32,
            pszWText: text.as_mut_ptr(),
        });
        let data = (&*accessible as *const MSAAMENUINFO) as usize;
        self.rows.push(Row { text, accessible });
        data
    }

    fn row(&self, data: usize) -> Option<&Row> {
        self.rows.iter().find(|row| (&*row.accessible as *const MSAAMENUINFO) as usize == data)
    }
}

impl Drop for Visuals {
    fn drop(&mut self) {
        for object in [self.font, self.background, self.highlight, self.divider] {
            if !object.is_null() {
                unsafe { DeleteObject(object); }
            }
        }
    }
}

fn scale(dpi: i32, px: i32) -> i32 { (px * dpi + 48) / 96 }

fn make_menu(items: &[Item], mut visual: Option<&mut Visuals>) -> HMENU {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() { return menu; }
        if let Some(v) = visual.as_ref() {
            let info = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND, hbrBack: v.background, ..std::mem::zeroed() };
            SetMenuInfo(menu, &info);
        }
        for item in items {
            let (id, name, enabled, child) = match item {
                Item::Action(id, name, enabled) => (*id, name.as_str(), *enabled, null_mut()),
                Item::Separator => (0, "", false, null_mut()),
                Item::Submenu(name, children) => (0, name.as_str(), true, make_menu(children, visual.as_deref_mut())),
            };
            let mut label = wide(name);
            let mut info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_STRING,
                fType: if name.is_empty() { MFT_SEPARATOR } else { MFT_STRING },
                fState: if enabled { MFS_ENABLED } else { MFS_DISABLED },
                wID: id,
                dwTypeData: label.as_mut_ptr(),
                ..std::mem::zeroed()
            };
            if !child.is_null() {
                info.fMask |= MIIM_SUBMENU;
                info.hSubMenu = child;
            }
            if let Some(v) = visual.as_mut() {
                info.fMask |= MIIM_DATA;
                info.fType |= MFT_OWNERDRAW;
                info.dwItemData = v.row_data(label);
            }
            if InsertMenuItemW(menu, u32::MAX, 1, &info) == 0 && !child.is_null() {
                DestroyMenu(child);
            }
        }
        menu
    }
}

pub(super) fn show(hwnd: HWND, palette: Option<Palette>, items: &[Item]) -> u32 {
    if ACTIVE.with(|active| active.borrow().is_some()) { return 0; }
    let mut visual = palette.and_then(|colors| Visuals::new(hwnd, colors));
    let menu = make_menu(items, visual.as_mut());
    if menu.is_null() { return 0; }
    ACTIVE.with(|active| *active.borrow_mut() = visual);
    let id = unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        id as u32
    };
    ACTIVE.with(|active| active.borrow_mut().take());
    id
}

pub(super) fn measure(hwnd: HWND, param: LPARAM) -> bool {
    ACTIVE.with(|active| {
        let active = active.borrow();
        let Some(v) = active.as_ref() else { return false };
        let Some(item) = (unsafe { (param as *mut MEASUREITEMSTRUCT).as_mut() }) else { return false };
        let Some(row) = v.row(item.itemData).filter(|_| item.CtlType == ODT_MENU) else { return false };
        let mut size = SIZE { cx: 0, cy: 0 };
        unsafe {
            let dc = GetDC(hwnd);
            if !dc.is_null() {
                let old = SelectObject(dc, v.font);
                GetTextExtentPoint32W(dc, row.text.as_ptr(), row.accessible.cchWText as i32, &mut size);
                SelectObject(dc, old);
                ReleaseDC(hwnd, dc);
            }
        }
        item.itemWidth = size.cx.max(scale(v.dpi, 188)) as u32 + scale(v.dpi, 48) as u32;
        item.itemHeight = scale(v.dpi, if row.accessible.cchWText == 0 { 9 } else { 34 }) as u32;
        true
    })
}

pub(super) fn draw(param: LPARAM) -> bool {
    ACTIVE.with(|active| {
        let active = active.borrow();
        let Some(v) = active.as_ref() else { return false };
        let Some(item) = (unsafe { (param as *const DRAWITEMSTRUCT).as_ref() }) else { return false };
        let Some(row) = v.row(item.itemData).filter(|_| item.CtlType == ODT_MENU) else { return false };
        let dc = item.hDC;
        let mut bounds = item.rcItem;
        let inset = scale(v.dpi, 12);
        unsafe {
            FillRect(dc, &bounds, v.background);
            if row.accessible.cchWText == 0 {
                bounds.left += inset;
                bounds.right -= inset;
                bounds.top = (bounds.top + bounds.bottom) / 2;
                bounds.bottom = bounds.top + 1;
                FillRect(dc, &bounds, v.divider);
                return true;
            }
            let saved = SaveDC(dc);
            if saved == 0 { return false; }
            if item.itemState & ODS_SELECTED != 0 {
                SelectObject(dc, v.highlight);
                SelectObject(dc, GetStockObject(NULL_PEN));
                let radius = scale(v.dpi, 16);
                RoundRect(dc, bounds.left + 4, bounds.top + 1, bounds.right - 4, bounds.bottom - 1, radius, radius);
            }
            SelectObject(dc, v.font);
            SetBkMode(dc, TRANSPARENT as i32);
            let color = if item.itemState & (ODS_DISABLED | ODS_GRAYED) != 0 { v.colors.dim } else { v.colors.text };
            SetTextColor(dc, color);
            bounds.left += inset;
            bounds.right -= 2 * inset;
            DrawTextW(dc, row.text.as_ptr(), row.accessible.cchWText as i32, &mut bounds, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
            RestoreDC(dc, saved);
        }
        true
    })
}

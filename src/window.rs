use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    HINSTANCE, HWND, LPARAM, LRESULT, MAX_PATH, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::{Dwm::*, Gdi::*};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemServices::SS_OWNERDRAW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::windows_text::wide;
use rytdl::{Download, Qualities, Source, State};

#[path = "paint.rs"]
mod paint;

const TITLE: &str = env!("CARGO_PKG_NAME");
const INTRO: &str = "YouTube videos and Shorts";
const PLACEHOLDER: &str = "Paste a YouTube link";
const TIMER: usize = 1;
const URL: u16 = 100;
const FOLDER: u16 = 101;
const ACTION: u16 = 102;
const MINIMIZE: u16 = 103;
const CLOSE: u16 = 104;
const STATUS: u16 = 105;
const QUALITY: u16 = 106;
const WIDTH: i32 = 496;
const HEIGHT: i32 = 448;

// GDI's COLORREF stores the red channel in the least significant byte.
const CREAM: u32 = 0xe6eef6;
const FIELD: u32 = 0xf5faff;
const INK: u32 = 0x1c150c;

fn scale(dpi: u32, n: i32) -> i32 {
    (n * dpi as i32 + 48) / 96
}

fn read_text(hwnd: HWND) -> OsString {
    unsafe {
        let mut buffer = vec![0u16; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
        let len = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        OsString::from_wide(&buffer[..len.max(0) as usize])
    }
}

fn set_text(hwnd: HWND, text: impl AsRef<OsStr>) {
    if read_text(hwnd) != text.as_ref() {
        unsafe {
            SetWindowTextW(hwnd, wide(text).as_ptr());
        }
        repaint(hwnd);
    }
}

fn repaint(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

fn font(dpi: u32, size: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -scale(dpi, size),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide("Segoe UI").as_ptr(),
        )
    }
}

fn quality_label(height: Option<u32>) -> String {
    match height {
        None => "Best available".into(),
        Some(4320) => "4320p (8K)".into(),
        Some(2160) => "2160p (4K)".into(),
        Some(h) => format!("{h}p"),
    }
}

fn saved_message(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // The final file carries the actual resolution even when a transfer was
    // too quick for a progress update or used a compatible alternative.
    if let Some((stem, extension @ ("mp4" | "webm"))) = name.rsplit_once('.')
        && let Some((title, suffix)) = stem.rsplit_once(" [")
        && let Some((id, value)) = suffix.split_once("] ")
        && id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && let Some(height) = value.strip_suffix('p').and_then(|s| s.parse().ok())
    {
        let format = if extension == "mp4" { "MP4" } else { "WebM" };
        return format!(
            "Saved · {} · {format}\n{title}",
            quality_label(Some(height))
        );
    }
    format!("Saved\n{name}")
}

fn control(parent: HWND, instance: HINSTANCE, id: u16, text: &str) -> io::Result<HWND> {
    let (class, style) = match id {
        URL => ("EDIT", WS_TABSTOP | ES_AUTOHSCROLL as u32),
        STATUS => ("STATIC", SS_OWNERDRAW),
        _ => ("BUTTON", WS_TABSTOP | BS_OWNERDRAW as u32),
    };
    unsafe {
        let handle = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            parent,
            id as usize as _,
            instance,
            null(),
        );
        if handle.is_null() {
            return Err(io::Error::other(format!(
                "Could not create {class} control. {}",
                io::Error::last_os_error()
            )));
        }
        if id != STATUS && SetWindowSubclass(handle, Some(child_proc), id.into(), 0) == 0 {
            return Err(io::Error::other(
                "Could not initialize the window controls.",
            ));
        }
        Ok(handle)
    }
}

// All callbacks run on the GUI thread. Calls into Windows can reenter window_proc,
// so no RefCell borrow may span a window or menu operation.
struct Ui {
    hwnd: HWND,
    link: HWND,
    folder: HWND,
    action: HWND,
    quality: HWND,
    status: HWND,
    minimize: HWND,
    close: HWND,
    body: Cell<HFONT>,
    small: Cell<HFONT>,
    hot: Cell<HWND>,
    directory: RefCell<PathBuf>,
    pending: RefCell<Option<Qualities>>,
    choices: RefCell<Vec<u32>>,
    requested: Cell<Option<u32>>,
    download: RefCell<Option<Download>>,
    progress: Cell<Option<u8>>,
    error: Cell<bool>,
    cancelling: Cell<bool>,
    closing: Cell<bool>,
    menu: RefCell<Vec<String>>,
}

impl Ui {
    fn new(hwnd: HWND, instance: HINSTANCE) -> io::Result<Self> {
        let child = |id, text: &str| control(hwnd, instance, id, text);
        let ui = Self {
            hwnd,
            link: child(URL, "")?,
            quality: child(QUALITY, &quality_label(None))?,
            folder: child(FOLDER, "Downloads")?,
            action: child(ACTION, "Download")?,
            minimize: child(MINIMIZE, "Minimize")?,
            close: child(CLOSE, "Close")?,
            status: child(STATUS, INTRO)?,
            body: Cell::default(),
            small: Cell::default(),
            hot: Cell::default(),
            directory: RefCell::new(downloads_folder()),
            pending: RefCell::default(),
            choices: RefCell::default(),
            requested: Cell::default(),
            download: RefCell::default(),
            progress: Cell::default(),
            error: Cell::default(),
            cancelling: Cell::default(),
            closing: Cell::default(),
            menu: RefCell::default(),
        };
        unsafe {
            SendMessageW(ui.link, EM_LIMITTEXT, 16385, 0);
            SendMessageW(
                ui.link,
                EM_SETMARGINS,
                (EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize,
                0,
            );
        }
        ui.layout();
        Ok(ui)
    }

    fn dpi(&self) -> u32 {
        unsafe { GetDpiForWindow(self.hwnd).max(96) }
    }

    fn layout(&self) {
        let dpi = self.dpi();
        let old_body = self.body.replace(font(dpi, 16));
        let old_small = self.small.replace(font(dpi, 15));
        unsafe {
            SendMessageW(self.link, WM_SETFONT, self.body.get() as usize, 1);
            DeleteObject(old_body);
            DeleteObject(old_small);
            for (handle, logical) in [
                (self.link, [77, 201, 370, 23]),
                (self.quality, [30, 247, 436, 51]),
                (self.folder, [30, 299, 436, 51]),
                (self.action, [30, 364, 436, 54]),
                (self.minimize, [399, 13, 42, 42]),
                (self.close, [441, 13, 42, 42]),
                (self.status, [32, 135, 432, 42]),
            ] {
                let [x, y, w, h] = logical.map(|v| scale(dpi, v));
                SetWindowPos(
                    handle,
                    null_mut(),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        repaint(self.hwnd);
    }

    fn show(&self, message: &str, progress: Option<u8>, error: bool) {
        if self.error.replace(error) != error {
            repaint(self.status);
        }
        if self.progress.replace(progress) != progress {
            repaint(self.hwnd);
        }
        set_text(self.status, message);
    }

    fn fail(&self, message: &str) {
        self.show(message, None, true);
    }

    fn source(&self) -> Option<Source> {
        match Source::parse(&read_text(self.link).to_string_lossy()) {
            Ok(source) => Some(source),
            Err(msg) => {
                self.fail(msg);
                unsafe {
                    SetFocus(self.link);
                }
                None
            }
        }
    }

    fn reset_lookup(&self) {
        self.pending.take();
        set_text(self.quality, quality_label(self.requested.get()));
    }

    fn edited(&self) {
        self.choices.borrow_mut().clear();
        self.requested.set(None);
        self.reset_lookup();
        self.show(INTRO, None, false);
        repaint(self.link);
    }

    fn choose_quality(&self) {
        if self.pending.borrow().is_some() {
            return;
        }
        if !self.choices.borrow().is_empty() {
            self.quality_menu();
            return;
        }
        let Some(source) = self.source() else { return };
        if let Source::File(_) = source {
            self.show("Direct links use the original file quality.", None, false);
            return;
        }
        match Qualities::start(source) {
            Ok(task) => {
                self.pending.replace(Some(task));
                set_text(self.quality, "Checking…");
                self.show("Checking available resolutions…", None, false);
            }
            Err(err) => self.fail(&err.to_string()),
        }
    }

    fn poll_quality(&self) {
        let result = self.pending.borrow().as_ref().and_then(Qualities::result);
        let Some(result) = result else { return };
        self.reset_lookup();
        match result {
            Ok(mut heights) if !heights.is_empty() => {
                heights.sort_unstable_by(|a, b| b.cmp(a));
                heights.dedup();
                self.choices.replace(heights);
                self.show(INTRO, None, false);
                if unsafe { GetForegroundWindow() == self.hwnd && GetFocus() == self.quality } {
                    self.quality_menu();
                }
            }
            Ok(_) => self.fail("No supported resolutions were found."),
            Err(message) => self.fail(&message),
        }
    }

    fn quality_menu(&self) {
        let heights = self.choices.borrow().clone();
        let options = std::iter::once(None)
            .chain(heights.into_iter().map(Some))
            .collect::<Vec<_>>();
        let selected = options.iter().position(|h| *h == self.requested.get());
        let labels = options.iter().copied().map(quality_label).collect();
        if let Some(index) = self.popup(self.quality, labels, selected)
            && let Some(&choice) = options.get(index)
        {
            self.requested.set(choice);
            set_text(self.quality, quality_label(choice));
            self.show(INTRO, None, false);
        }
    }

    fn folder_menu(&self) {
        let commands = vec!["Choose folder…".into(), "Open folder".into()];
        let directory = self.directory.borrow().clone();
        match self.popup(self.folder, commands, None) {
            Some(0) => {
                if let Some(path) = pick_folder(self.hwnd, &directory) {
                    let label = path.file_name().unwrap_or(path.as_os_str());
                    set_text(self.folder, label);
                    self.directory.replace(path);
                    self.show(INTRO, None, false);
                }
            }
            Some(1) => {
                if !directory.is_absolute() || !directory.is_dir() {
                    self.fail("Choose an existing folder first.");
                    return;
                }
                let result = unsafe {
                    ShellExecuteW(
                        self.hwnd,
                        wide("explore").as_ptr(),
                        wide(directory).as_ptr(),
                        null(),
                        null(),
                        SW_SHOWNORMAL,
                    )
                };
                if result as isize <= 32 {
                    self.fail("Windows could not open the selected folder.");
                }
            }
            _ => {}
        }
    }

    // TrackPopupMenu keeps native keyboard navigation, focus and monitor placement.
    fn popup(&self, button: HWND, labels: Vec<String>, selected: Option<usize>) -> Option<usize> {
        if !self.menu.borrow().is_empty() {
            return None;
        }
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            let bg = CreateSolidBrush(CREAM);
            let info = MENUINFO {
                cbSize: size_of::<MENUINFO>() as u32,
                fMask: MIM_STYLE | MIM_BACKGROUND,
                dwStyle: MNS_NOCHECK,
                hbrBack: bg,
                ..Default::default()
            };
            SetMenuInfo(menu, &info);
            for (index, label) in labels.iter().enumerate() {
                let mut text = wide(label);
                let item = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_FTYPE | MIIM_ID | MIIM_STRING | MIIM_STATE,
                    fType: MFT_OWNERDRAW,
                    fState: if selected == Some(index) {
                        MFS_CHECKED
                    } else {
                        0
                    },
                    wID: index as u32 + 1,
                    dwTypeData: text.as_mut_ptr(),
                    ..Default::default()
                };
                InsertMenuItemW(menu, index as u32, 1, &item);
            }
            self.menu.replace(labels);
            let mut rect = RECT::default();
            GetWindowRect(button, &mut rect);
            let id = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_BOTTOMALIGN | TPM_RIGHTALIGN,
                rect.right,
                rect.top - scale(self.dpi(), 5),
                0,
                self.hwnd,
                null(),
            );
            self.menu.take();
            DestroyMenu(menu);
            DeleteObject(bg);
            (id as usize).checked_sub(1)
        }
    }

    fn start(&self) {
        if self.download.borrow().is_some() {
            self.cancel();
            return;
        }
        let Some(source) = self.source() else { return };
        self.reset_lookup();
        let directory = self.directory.borrow().clone();
        match Download::start(source, directory, self.requested.get()) {
            Ok(download) => {
                self.download.replace(Some(download));
                self.busy(true);
                self.show("Opening video link…", Some(0), false);
            }
            Err(e) => self.fail(&format!("Could not start the download. {e}")),
        }
    }

    fn busy(&self, busy: bool) {
        set_text(self.action, if busy { "Cancel" } else { "Download" });
        unsafe {
            SendMessageW(self.link, EM_SETREADONLY, usize::from(busy), 0);
            EnableWindow(self.folder, i32::from(!busy));
            EnableWindow(self.quality, i32::from(!busy));
            EnableWindow(self.action, 1);
            SetFocus(if busy { self.action } else { self.link });
            if !busy {
                SendMessageW(self.link, EM_SETSEL, 0, -1);
            }
        }
    }

    fn cancel(&self) {
        if self.cancelling.get() {
            return;
        }
        {
            let slot = self.download.borrow();
            let Some(task) = slot.as_ref() else { return };
            task.cancel();
        }
        self.cancelling.set(true);
        set_text(self.action, "Cancelling…");
        unsafe {
            EnableWindow(self.action, 0);
        }
        self.show("Cancelling…", self.progress.get(), false);
    }

    fn tick(&self) {
        let state = self.download.borrow().as_ref().map(Download::state);
        match state {
            None => self.poll_quality(),
            Some(State::Saved(path)) => self.complete(&saved_message(&path), false),
            Some(State::Failed(error)) => self.complete(&error.to_string(), true),
            Some(State::Cancelled) => self.complete("Download cancelled.", false),
            Some(_) if self.cancelling.get() => {}
            Some(State::Connecting) => {}
            Some(State::Downloading(progress)) => {
                let percent = progress.percent();
                let label = progress.label;
                let mut message = "Downloading".to_owned();
                if !label.is_empty() {
                    message.push_str(&format!(" · {label}"));
                }
                if let Some(n) = percent {
                    message.push_str(&format!(" · {n}%"));
                }
                self.show(&message, percent.or(Some(0)), false);
            }
            Some(State::Combining) => self.show("Combining video and audio…", Some(99), false),
            Some(State::Finishing) => self.show("Saving video…", Some(99), false),
        }
    }

    fn complete(&self, message: &str, is_error: bool) {
        self.download.take();
        self.cancelling.set(false);
        if self.closing.get() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        } else {
            self.busy(false);
            self.show(message, None, is_error);
        }
    }

    fn draw(&self, item: &DRAWITEMSTRUCT) {
        let dpi = self.dpi();
        let dc = item.hDC;
        let selected = item.itemState & ODS_SELECTED != 0;
        let mut rect = item.rcItem;
        match item.CtlType {
            ODT_MENU => {
                let Some(label) = self
                    .menu
                    .borrow()
                    .get((item.itemID as usize).saturating_sub(1))
                    .cloned()
                else {
                    return;
                };
                unsafe {
                    SetDCBrushColor(dc, if selected { 0xcfd9e4 } else { CREAM });
                    FillRect(dc, &rect, GetStockObject(DC_BRUSH));
                    rect.left += scale(dpi, 15);
                    rect.right -= scale(dpi, 12);
                }
                let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
                draw_text(dc, self.small.get(), &label, rect, INK, flags);
                if item.itemState & ODS_CHECKED != 0 {
                    draw_text(dc, self.body.get(), "✓", rect, INK, flags | DT_RIGHT);
                }
            }
            ODT_STATIC => {
                let label = read_text(self.status);
                let color = if self.error.get() { 0x293083 } else { 0x585d62 };
                unsafe {
                    SetDCBrushColor(dc, CREAM);
                    FillRect(dc, &rect, GetStockObject(DC_BRUSH));
                }
                draw_text(
                    dc,
                    self.small.get(),
                    &label.to_string_lossy(),
                    rect,
                    color,
                    DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
            _ => {
                let label = read_text(item.hwndItem);
                let focus =
                    item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0;
                let hot = self.hot.get() == item.hwndItem && item.itemState & ODS_DISABLED == 0;
                buffered(dc, &rect, |buffer| {
                    paint::button(
                        buffer,
                        dpi,
                        item.CtlID as u16,
                        &label.to_string_lossy(),
                        hot,
                        selected,
                        focus,
                    )
                });
            }
        }
    }

    fn background(&self) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(self.hwnd, &mut ps);
            let mut rect = RECT::default();
            GetClientRect(self.hwnd, &mut rect);
            let focused = GetFocus() == self.link && GetWindowTextLengthW(self.link) > 0;
            buffered(dc, &rect, |target| {
                paint::background(target, self.dpi(), focused, self.progress.get())
            });
            EndPaint(self.hwnd, &ps);
        }
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.body.get());
            DeleteObject(self.small.get());
        }
    }
}

fn buffered(dc: HDC, rect: &RECT, paint: impl FnOnce(HDC)) {
    unsafe {
        let mut target = null_mut();
        let buf = BeginBufferedPaint(dc, rect, BPBF_COMPATIBLEBITMAP, null(), &mut target);
        if buf == 0 {
            paint(dc);
        } else {
            paint(target);
            EndBufferedPaint(buf, 1);
        }
    }
}

fn draw_text(
    dc: HDC,
    font: HFONT,
    label: &str,
    mut rect: RECT,
    color: u32,
    flags: DRAW_TEXT_FORMAT,
) {
    unsafe {
        let saved = SaveDC(dc);
        SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
        DrawTextW(dc, wide(label).as_ptr(), -1, &mut rect, flags);
        RestoreDC(dc, saved);
    }
}

// The native single-line edit keeps standard input methods, clipboard and undo.
// Keep the empty-field hint readable when the input has keyboard focus.
unsafe extern "system" fn child_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if message == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(child_proc), id);
        }
        if id == usize::from(URL) {
            if message == WM_PAINT && GetWindowTextLengthW(hwnd) == 0 {
                let result = DefSubclassProc(hwnd, message, wparam, lparam);
                let dc = GetDC(hwnd);
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect);
                let caret = HideCaret(hwnd);
                draw_text(
                    dc,
                    SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT,
                    PLACEHOLDER,
                    rect,
                    0x676e76,
                    DT_SINGLELINE | DT_NOPREFIX,
                );
                if caret != 0 {
                    ShowCaret(hwnd);
                }
                ReleaseDC(hwnd, dc);
                return result;
            }
            if message == WM_KEYDOWN
                && wparam == VK_A as usize
                && GetKeyState(VK_CONTROL as i32) < 0
            {
                SendMessageW(hwnd, EM_SETSEL, 0, -1);
                return 0;
            }
        } else if matches!(message, WM_MOUSEMOVE | WM_MOUSELEAVE | WM_SETCURSOR) {
            let ptr = GetWindowLongPtrW(GetParent(hwnd), GWLP_USERDATA) as *const Ui;
            if let Some(ui) = ptr.as_ref() {
                if message == WM_SETCURSOR {
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                    return 1;
                }
                if message == WM_MOUSEMOVE && ui.hot.replace(hwnd) != hwnd {
                    let mut tracking = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tracking);
                    repaint(hwnd);
                } else if message == WM_MOUSELEAVE {
                    if ui.hot.get() == hwnd {
                        ui.hot.set(null_mut());
                    }
                    repaint(hwnd);
                }
            }
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_DESTROY {
            KillTimer(hwnd, TIMER);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            return 0;
        }
        if msg == WM_ERASEBKGND {
            return 1;
        }
        // The message loop owns this object until after DestroyWindow.
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Ui;
        let Some(ui) = ptr.as_ref() else {
            return DefWindowProcW(hwnd, msg, w, l);
        };
        match msg {
            WM_PAINT => {
                ui.background();
                return 0;
            }
            WM_DRAWITEM => {
                if let Some(item) = (l as *const DRAWITEMSTRUCT).as_ref() {
                    ui.draw(item);
                    return 1;
                }
            }
            WM_MEASUREITEM => {
                if let Some(item) = (l as *mut MEASUREITEMSTRUCT).as_mut()
                    && item.CtlType == ODT_MENU
                {
                    item.itemWidth = scale(ui.dpi(), 184) as u32;
                    item.itemHeight = scale(ui.dpi(), 35) as u32;
                    return 1;
                }
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC if l as HWND == ui.link => {
                let dc = w as HDC;
                SetTextColor(dc, INK);
                SetBkColor(dc, FIELD);
                SetDCBrushColor(dc, FIELD);
                return GetStockObject(DC_BRUSH) as isize;
            }
            WM_NCHITTEST => {
                let mut point = POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                };
                ScreenToClient(hwnd, &mut point);
                if point.y < scale(ui.dpi(), 66) && point.x < scale(ui.dpi(), 399) {
                    return HTCAPTION as isize;
                }
            }
            WM_LBUTTONDOWN => {
                let x = l as i16 as i32;
                let y = (l >> 16) as i16 as i32;
                let dpi = ui.dpi();
                if (scale(dpi, 30)..scale(dpi, 466)).contains(&x)
                    && (scale(dpi, 185)..scale(dpi, 239)).contains(&y)
                {
                    SetFocus(ui.link);
                }
                return 0;
            }
            WM_DPICHANGED => {
                if let Some(rect) = (l as *const RECT).as_ref() {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        rect.left,
                        rect.top,
                        scale(ui.dpi(), WIDTH),
                        scale(ui.dpi(), HEIGHT),
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                    ui.layout();
                }
                return 0;
            }
            WM_TIMER if w == TIMER => {
                ui.tick();
                return 0;
            }
            WM_CLOSE if ui.download.borrow().is_some() => {
                ui.closing.set(true);
                ui.cancel();
                return 0;
            }
            WM_COMMAND => {
                let id = w as u16;
                let event = (w >> 16) as u32;
                if id == URL {
                    if event == EN_CHANGE && ui.download.borrow().is_none() {
                        ui.edited();
                    }
                    if matches!(event, EN_SETFOCUS | EN_KILLFOCUS | EN_CHANGE) {
                        repaint(hwnd);
                    }
                } else if event == BN_CLICKED {
                    match id {
                        ACTION => ui.start(),
                        QUALITY if ui.download.borrow().is_none() => ui.choose_quality(),
                        FOLDER if ui.download.borrow().is_none() => ui.folder_menu(),
                        MINIMIZE => {
                            ShowWindow(hwnd, SW_MINIMIZE);
                        }
                        CLOSE => {
                            PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        }
                        _ => {}
                    }
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, w, l)
    }
}

fn event_loop(ui: &Ui) -> io::Result<()> {
    unsafe {
        SetWindowLongPtrW(ui.hwnd, GWLP_USERDATA, ui as *const Ui as isize);
        if SetTimer(ui.hwnd, TIMER, 100, None) == 0 {
            return Err(io::Error::last_os_error());
        }
        ShowWindow(ui.hwnd, SW_SHOWNORMAL);
        SetFocus(ui.link);
        let mut message = MSG::default();
        loop {
            match GetMessageW(&mut message, null_mut(), 0, 0) {
                -1 => return Err(io::Error::last_os_error()),
                0 => return Ok(()),
                _ => {}
            }
            if message.message == WM_KEYDOWN {
                let focus = GetFocus();
                let first = message.lParam & (1 << 30) == 0;
                match message.wParam as u16 {
                    VK_TAB => {
                        let previous = GetKeyState(VK_SHIFT as i32) < 0;
                        let next = GetNextDlgTabItem(ui.hwnd, focus, i32::from(previous));
                        if !next.is_null() {
                            SetFocus(next);
                        }
                        continue;
                    }
                    VK_ESCAPE => {
                        ui.reset_lookup();
                        if ui.download.borrow().is_some() {
                            ui.cancel();
                        } else {
                            ui.show(INTRO, None, false);
                        }
                        continue;
                    }
                    VK_RETURN => {
                        if first {
                            let target = if focus == ui.link { ui.action } else { focus };
                            if !target.is_null() && IsWindowEnabled(target) != 0 {
                                SendMessageW(target, BM_CLICK, 0, 0);
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn run_window() -> io::Result<()> {
    let _graphics = paint::init()?;
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let dpi = GetDpiForSystem().max(96);
        // EDIT, BUTTON and STATIC are already registered by USER32.
        let instance = GetModuleHandleW(null());
        let class_name = wide("RustVideoDownloader");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
            lpszClassName: class_name.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut work = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut work).cast(), 0);
        let width = scale(dpi, WIDTH);
        let height = scale(dpi, HEIGHT);
        let x = work.left + ((work.right - work.left - width) / 2).max(0);
        let y = work.top + ((work.bottom - work.top - height) / 2).max(0);
        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT | WS_EX_APPWINDOW,
            class_name.as_ptr(),
            wide(TITLE).as_ptr(),
            WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        for (attribute, value) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, 0i32),
            (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND),
        ] {
            DwmSetWindowAttribute(
                hwnd,
                attribute as u32,
                (&raw const value).cast(),
                size_of::<i32>() as u32,
            );
        }
        let initialized = BufferedPaintInit() >= 0;
        let ui = Ui::new(hwnd, instance);
        let result = ui
            .as_ref()
            .map_err(|err| io::Error::other(err.to_string()))
            .and_then(event_loop);
        if IsWindow(hwnd) != 0 {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DestroyWindow(hwnd);
        }
        if initialized {
            BufferedPaintUnInit();
        }
        result
    }
}

pub fn run() {
    unsafe {
        let com = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        if let Err(error) = run_window() {
            MessageBoxW(
                null_mut(),
                wide(format!("Could not open the application. {error}")).as_ptr(),
                wide(TITLE).as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
        if com >= 0 {
            CoUninitialize();
        }
    }
}

fn downloads_folder() -> PathBuf {
    unsafe {
        let mut path = null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Downloads, 0, null_mut(), &mut path) >= 0
            && !path.is_null()
        {
            let len = (0..).take_while(|i| *path.add(*i) != 0).count();
            let result = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(path, len)));
            CoTaskMemFree(path.cast());
            return result;
        }
    }
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("Downloads")
}

unsafe extern "system" fn browse_callback(
    window: HWND,
    message: u32,
    _: LPARAM,
    selected: LPARAM,
) -> i32 {
    if message == BFFM_INITIALIZED {
        unsafe { SendMessageW(window, BFFM_SETSELECTIONW, 1, selected) };
    }
    0
}

fn pick_folder(owner: HWND, current: &Path) -> Option<PathBuf> {
    let initial = wide(current);
    let title = wide("Choose where to save downloaded videos.");
    let mut display = [0u16; MAX_PATH as usize];
    let info = BROWSEINFOW {
        hwndOwner: owner,
        pidlRoot: null_mut(),
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        lpfn: Some(browse_callback),
        lParam: initial.as_ptr() as isize,
        iImage: 0,
    };
    unsafe {
        let item = SHBrowseForFolderW(&info);
        if item.is_null() {
            return None;
        }
        let mut path = vec![0u16; 32768];
        let result = SHGetPathFromIDListEx(item, path.as_mut_ptr(), path.len() as u32, 0);
        CoTaskMemFree(item.cast());
        let len = path.iter().position(|&c| c == 0).unwrap_or(path.len());
        (result != 0 && len > 0).then(|| PathBuf::from(OsString::from_wide(&path[..len])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_status_keeps_the_resolution_visible_first() {
        for (resolution, label) in [(4320, "4320p (8K)"), (2160, "2160p (4K)"), (720, "720p")] {
            let name = format!("Recording [abcDEF_12-3] {resolution}p.webm");
            assert_eq!(
                saved_message(Path::new(&name)),
                format!("Saved · {label} · WebM\nRecording"),
            );
        }
        assert_eq!(saved_message(Path::new("sample.mp4")), "Saved\nsample.mp4");
    }
}

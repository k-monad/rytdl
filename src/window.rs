use std::ffi::{OsStr, OsString};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::{cell::RefCell, io};

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, MAX_PATH, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    COLOR_WINDOW, CreateFontW, DeleteObject, GetSysColorBrush, HFONT,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemServices::SS_NOPREFIX;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, SetFocus, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::download::{Download, State, filename};
use crate::video_url::Source;
use crate::windows_text::wide;

const TITLE: &str = "Video Downloader";
const BROWSE: u16 = 101;
const START: u16 = 102;
const CANCEL: u16 = 103;
const OPEN: u16 = 104;
const TIMER: usize = 1;

struct Window {
    handle: HWND,
    dpi: u32,
    instance: HINSTANCE,
    body: HFONT,
    heading: HFONT,
}

impl Window {
    fn scale(&self, size: i32) -> i32 {
        scale(self.dpi, size)
    }

    fn control(
        &self,
        class: &str,
        text: &str,
        id: u16,
        style: u32,
        bounds: [i32; 4],
    ) -> io::Result<HWND> {
        let extended = if class == "EDIT" { WS_EX_CLIENTEDGE } else { 0 };
        let [x, y, width, height] = bounds.map(|value| self.scale(value));
        let handle = unsafe {
            CreateWindowExW(
                extended,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                width,
                height,
                self.handle,
                id as usize as _,
                self.instance,
                null(),
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let font = if text == TITLE {
            self.heading
        } else {
            self.body
        };
        unsafe { SendMessageW(handle, WM_SETFONT, font as usize, 1) };
        Ok(handle)
    }
}

struct Ui {
    window: Window,
    url: HWND,
    folder: HWND,
    browse: HWND,
    start: HWND,
    cancel: HWND,
    open: HWND,
    progress: HWND,
    status: HWND,
    download: Option<Download>,
    cancelling: bool,
    closing: bool,
}

impl Ui {
    fn new(window: Window) -> io::Result<Self> {
        let label = |text, bounds| window.control("STATIC", text, 0, SS_NOPREFIX, bounds);
        let edit =
            |bounds| window.control("EDIT", "", 0, WS_TABSTOP | ES_AUTOHSCROLL as u32, bounds);
        let button = |text, id, style, bounds| {
            window.control("BUTTON", text, id, WS_TABSTOP | style, bounds)
        };

        label(TITLE, [28, 20, 570, 36])?;
        label(
            "Paste a YouTube link or a direct HTTPS video link.",
            [28, 59, 574, 22],
        )?;
        label("Video link", [28, 97, 570, 22])?;
        let url = edit([28, 120, 576, 32])?;
        label("Save to", [28, 168, 570, 22])?;
        let folder = edit([28, 191, 458, 32])?;
        let browse = button("Browse…", BROWSE, BS_PUSHBUTTON as u32, [498, 190, 106, 34])?;
        let start = button(
            "Download",
            START,
            BS_DEFPUSHBUTTON as u32,
            [28, 245, 138, 36],
        )?;
        let cancel = button("Cancel", CANCEL, BS_PUSHBUTTON as u32, [177, 245, 93, 36])?;
        let open = button(
            "Open folder",
            OPEN,
            BS_PUSHBUTTON as u32,
            [476, 245, 128, 36],
        )?;
        let progress = window.control("msctls_progress32", "", 0, PBS_SMOOTH, [28, 307, 576, 9])?;
        let status = label("Ready. Paste a video link to begin.", [28, 329, 576, 80])?;
        set_text(folder, downloads_folder());
        unsafe {
            SendMessageW(url, EM_LIMITTEXT, 16385, 0);
            SendMessageW(folder, EM_LIMITTEXT, 32767, 0);
            SendMessageW(
                url,
                EM_SETCUEBANNER,
                0,
                wide("https://www.youtube.com/watch?v=…").as_ptr() as isize,
            );
            EnableWindow(cancel, 0);
        }

        Ok(Self {
            window,
            url,
            folder,
            browse,
            start,
            cancel,
            open,
            progress,
            status,
            download: None,
            cancelling: false,
            closing: false,
        })
    }

    fn start(&mut self) {
        if self.download.is_some() {
            return;
        }
        let raw_url = read_text(self.url).to_string_lossy().into_owned();
        let source = match Source::parse(&raw_url) {
            Ok(source) => source,
            Err(message) => {
                self.show(message, 0);
                unsafe { SetFocus(self.url) };
                return;
            }
        };
        let destination = self.destination();
        match Download::start(source, destination) {
            Ok(download) => {
                self.download = Some(download);
                self.set_busy(true);
                self.show("Opening video link…", 0);
            }
            Err(error) => self.show(&format!("Could not start the download. {error}"), 0),
        }
    }

    fn destination(&self) -> PathBuf {
        PathBuf::from(read_text(self.folder))
    }

    fn set_busy(&self, busy: bool) {
        unsafe {
            if busy {
                EnableWindow(self.cancel, 1);
                SetFocus(self.cancel);
            }
            for control in [self.url, self.folder, self.browse, self.start, self.open] {
                EnableWindow(control, i32::from(!busy));
            }
            if !busy {
                EnableWindow(self.cancel, 0);
                SetFocus(self.url);
            }
        }
    }

    fn browse(&mut self) {
        if let Some(folder) = pick_folder(self.window.handle, &self.destination()) {
            set_text(self.folder, &folder);
        }
    }

    fn open_folder(&self) {
        let folder = self.destination();
        if !folder.is_absolute() || !folder.is_dir() {
            self.show("Choose an existing folder first.", 0);
            return;
        }
        let result = unsafe {
            ShellExecuteW(
                self.window.handle,
                wide("explore").as_ptr(),
                wide(&folder).as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            self.show("Windows could not open the selected folder.", 0);
        }
    }

    fn cancel(&mut self) {
        if let Some(download) = &self.download {
            download.cancel();
            self.cancelling = true;
            unsafe { EnableWindow(self.cancel, 0) };
            self.show("Cancelling…", 0);
        }
    }

    fn tick(&mut self) {
        let Some(download) = &self.download else {
            return;
        };
        match download.state() {
            State::Saved(path) => {
                self.complete(&format!("Saved\n{}", filename(&path)), 100);
            }
            State::Failed(error) => self.complete(&error, 0),
            State::Cancelled => self.complete("Download cancelled.", 0),
            _ if self.cancelling => {}
            State::Connecting => self.show("Opening video link…", 0),
            State::Downloading(Some(percent)) => {
                self.show(&format!("Downloading video… {percent}%"), percent)
            }
            State::Downloading(None) => self.show("Downloading video…", 0),
            State::Combining => self.show("Combining video and audio…", 99),
            State::Finishing => self.show("Saving video…", 99),
        }
    }

    fn complete(&mut self, message: &str, percent: u8) {
        self.download = None;
        self.cancelling = false;
        if self.closing {
            unsafe { DestroyWindow(self.window.handle) };
        } else {
            self.show(message, percent);
            self.set_busy(false);
        }
    }

    fn show(&self, message: &str, percent: u8) {
        if read_text(self.status) != OsStr::new(message) {
            set_text(self.status, message);
        }
        unsafe { SendMessageW(self.progress, PBM_SETPOS, percent.into(), 0) };
    }
}

fn read_text(handle: HWND) -> OsString {
    unsafe {
        let mut buffer = vec![0u16; GetWindowTextLengthW(handle).max(0) as usize + 1];
        let len = GetWindowTextW(handle, buffer.as_mut_ptr(), buffer.len() as i32);
        OsString::from_wide(&buffer[..len.max(0) as usize])
    }
}

fn set_text(handle: HWND, text: impl AsRef<OsStr>) {
    unsafe { SetWindowTextW(handle, wide(text).as_ptr()) };
}

fn scale(dpi: u32, logical_pixels: i32) -> i32 {
    (logical_pixels * dpi as i32 + 48) / 96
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
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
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

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_DESTROY {
        unsafe {
            KillTimer(hwnd, TIMER);
            PostQuitMessage(0);
        }
        return 0;
    }
    let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Ui>;
    if !state.is_null() {
        let id = wparam as u16;
        let button = message == WM_COMMAND && wparam >> 16 == BN_CLICKED as usize;
        if let Ok(mut ui) = unsafe { &*state }.try_borrow_mut() {
            match message {
                WM_TIMER if wparam == TIMER => {
                    ui.tick();
                    return 0;
                }
                WM_CLOSE if ui.download.is_some() => {
                    ui.closing = true;
                    ui.cancel();
                    return 0;
                }
                WM_COMMAND if button && matches!(id, BROWSE | START | CANCEL | OPEN) => {
                    match id {
                        BROWSE => ui.browse(),
                        START => ui.start(),
                        CANCEL => ui.cancel(),
                        OPEN => ui.open_folder(),
                        _ => unreachable!(),
                    }
                    return 0;
                }
                _ => {}
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn create_font(dpi: u32, size: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -scale(dpi, size),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
            wide("Segoe UI").as_ptr(),
        )
    }
}

fn run_window() -> io::Result<()> {
    unsafe {
        SetProcessDPIAware();
        let dpi = GetDpiForSystem().max(96);
        let common = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS,
        };
        if InitCommonControlsEx(&common) == 0 {
            return Err(io::Error::last_os_error());
        }
        let instance = GetModuleHandleW(null());
        let class_name = wide("RustVideoDownloader");
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszClassName: class_name.as_ptr(),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let extended_style = WS_EX_CONTROLPARENT;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scale(dpi, 632),
            bottom: scale(dpi, 421),
        };
        if AdjustWindowRectExForDpi(&mut rect, style, 0, extended_style, dpi) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut work: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut work).cast(), 0);
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let x = work.left + ((work.right - work.left - width) / 2).max(0);
        let y = work.top + ((work.bottom - work.top - height) / 2).max(0);
        let hwnd = CreateWindowExW(
            extended_style,
            class_name.as_ptr(),
            wide(TITLE).as_ptr(),
            style,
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
        let body = create_font(dpi, 16, 400);
        let heading = create_font(dpi, 27, 600);
        let window = Window {
            handle: hwnd,
            dpi,
            instance,
            body,
            heading,
        };
        let result = (|| {
            let ui = Box::new(RefCell::new(Ui::new(window)?));
            let link = ui.borrow().url;
            let folder = ui.borrow().folder;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*ui as *const RefCell<Ui>) as isize);
            if SetTimer(hwnd, TIMER, 110, None) == 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return Err(io::Error::last_os_error());
            }
            ShowWindow(hwnd, SW_SHOWNORMAL);
            SetFocus(link);
            let mut message: MSG = zeroed();
            let result = loop {
                match GetMessageW(&mut message, null_mut(), 0, 0) {
                    -1 => break Err(io::Error::last_os_error()),
                    0 => break Ok(()),
                    _ => {}
                }
                if message.message == WM_KEYDOWN && message.wParam == VK_RETURN as usize {
                    let focused = GetFocus();
                    if focused == link || focused == folder {
                        SendMessageW(hwnd, WM_COMMAND, START.into(), 0);
                        continue;
                    }
                }
                if IsDialogMessageW(hwnd, &message) == 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            };
            if IsWindow(hwnd) != 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DestroyWindow(hwnd);
            }
            result
        })();
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        DeleteObject(body);
        DeleteObject(heading);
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

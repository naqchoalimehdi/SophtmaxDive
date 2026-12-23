use crate::{CaptureResult, DisplayInfo, OsBackend, UiElement, WindowInfo};
use anyhow::{anyhow, Context, Result};
use dive_core::skill::UiTarget;
use dive_core::util::truncate_chars;
use image::codecs::jpeg::JpegEncoder;
use image::{imageops::FilterType, RgbImage};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::{Duration, Instant};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT, VK_LBUTTON, VK_LEFT, VK_LWIN, VK_MENU,
    VK_NEXT, VK_PRIOR, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetCursorPos, GetForegroundWindow, GetSystemMetrics,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SetForegroundWindow, ShowWindow, SM_CXSCREEN,
    SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_RESTORE, SW_SHOWNORMAL, WM_CLOSE,
};

const CF_UNICODETEXT: u32 = 13;

pub struct WindowsBackend;

impl Default for WindowsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsBackend {
    pub fn new() -> Self {
        // Ensure exact 1:1 physical coordinates across GetSystemMetrics, BitBlt, UIA, and SendInput.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        Self
    }

    fn ensure_com() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }

    fn create_uia() -> Result<IUIAutomation> {
        Self::ensure_com();
        unsafe {
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .context("CoCreateInstance(CUIAutomation)")
        }
    }

    /// Reads one element's properties. With `cached`, they come from the cache request used to
    /// find it, which avoids several cross-process calls per element.
    fn element_to_ui(el: &IUIAutomationElement, idx: usize, cached: bool) -> Option<UiElement> {
        unsafe {
            let (rect, name, automation_id, control_type) = if cached {
                (
                    el.CachedBoundingRectangle(),
                    el.CachedName(),
                    el.CachedAutomationId(),
                    el.CachedControlType(),
                )
            } else {
                (
                    el.CurrentBoundingRectangle(),
                    el.CurrentName(),
                    el.CurrentAutomationId(),
                    el.CurrentControlType(),
                )
            };
            let rect = rect.ok()?;
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width <= 0 || height <= 0 {
                return None;
            }
            let name = name.map(|b| b.to_string()).unwrap_or_default().trim().to_string();
            let automation_id =
                automation_id.map(|b| b.to_string()).unwrap_or_default().trim().to_string();
            if name.is_empty() && automation_id.is_empty() {
                return None;
            }
            Some(UiElement {
                id: format!("e{}", idx),
                name,
                control_type: control_type_name(control_type.map(|c| c.0).unwrap_or(0)).to_string(),
                automation_id,
                x: rect.left,
                y: rect.top,
                width,
                height,
            })
        }
    }

    /// Finds the best visible window: exact title, then title substring, then process name.
    /// Without this order "Word" could pick a window merely owned by a matching process.
    fn find_window(&self, needle: &str) -> Result<WindowInfo> {
        best_window_match(self.list_windows()?, needle)
            .ok_or_else(|| anyhow!("No visible window matching '{}'", needle))
    }

    fn window_info_from_hwnd(hwnd: HWND, fg: HWND) -> Option<WindowInfo> {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return None;
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            let read = GetWindowTextW(hwnd, &mut buf);
            let title = String::from_utf16_lossy(&buf[..read as usize])
                .trim()
                .to_string();
            if title.is_empty() {
                return None;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let process_name = process_name_for_pid(pid).unwrap_or_default();
            Some(WindowInfo {
                handle: hwnd.0 as isize,
                title,
                process_name,
                is_foreground: hwnd == fg,
            })
        }
    }
}

fn best_window_match(windows: Vec<WindowInfo>, needle: &str) -> Option<WindowInfo> {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    windows
        .into_iter()
        .filter_map(|w| {
            let title = w.title.to_lowercase();
            let rank = if title == needle {
                0
            } else if title.contains(&needle) {
                1
            } else if w.process_name.to_lowercase().contains(&needle) {
                2
            } else {
                return None;
            };
            Some((rank, w))
        })
        // min_by_key keeps the first (topmost in z-order) among equals.
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, w)| w)
}

fn process_name_for_pid(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        // LIMITED_INFORMATION also works for elevated processes.
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        res.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().map(str::to_string)
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

/// Waits briefly until `hwnd`, or a dialog of the same app, is really in the foreground.
fn wait_foreground(hwnd: HWND, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let fg = unsafe { GetForegroundWindow() };
        if fg == hwnd || (!fg.0.is_null() && window_pid(fg) == window_pid(hwnd)) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Injects input and reports when Windows refuses it (e.g. the target runs as administrator).
fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    // Smaller batches keep long text within the input queue.
    for chunk in inputs.chunks(500) {
        let sent = unsafe { SendInput(chunk, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != chunk.len() {
            return Err(anyhow!(
                "Windows blocked simulated input (is the target app running as administrator?)"
            ));
        }
    }
    Ok(())
}

/// Maps a physical pixel to SendInput's 0..65536 range so that it lands on exactly that pixel.
fn to_absolute(pos: i32, origin: i32, size: i32) -> i32 {
    let size = size.max(1) as i64;
    let offset = (pos as i64 - origin as i64).clamp(0, size - 1);
    ((offset * 65536 + size - 1) / size) as i32
}

/// Mouse event at a pixel anywhere on the virtual desktop (all monitors).
fn mouse_input(x: i32, y: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: to_absolute(x, left, width),
                dy: to_absolute(y, top, height),
                mouseData: data as u32,
                dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Quotes one argument following the CommandLineToArgvW rules.
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                backslashes = 0;
                out.push('"');
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Opens the clipboard, retrying while another app briefly holds it.
fn open_clipboard() -> Result<()> {
    let mut last = Ok(());
    for _ in 0..10 {
        last = unsafe { OpenClipboard(HWND::default()) };
        if last.is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    last.context("OpenClipboard (another app is holding the clipboard)")
}

fn is_key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50023 => "Tree",
        50024 => "TreeItem",
        50026 => "Group",
        50030 => "Document",
        50032 => "Window",
        50033 => "Pane",
        _ => "Control",
    }
}

impl OsBackend for WindowsBackend {
    fn display_info(&self) -> Result<DisplayInfo> {
        unsafe {
            let width = GetSystemMetrics(SM_CXSCREEN);
            let height = GetSystemMetrics(SM_CYSCREEN);
            Ok(DisplayInfo { width, height })
        }
    }

    fn cursor_pos(&self) -> Result<(i32, i32)> {
        unsafe {
            let mut pt = POINT::default();
            GetCursorPos(&mut pt)?;
            Ok((pt.x, pt.y))
        }
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        unsafe {
            let fg = GetForegroundWindow();
            let mut ctx: (HWND, Vec<WindowInfo>) = (fg, Vec::new());
            unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
                let state = &mut *(lparam.0 as *mut (HWND, Vec<WindowInfo>));
                if let Some(info) = WindowsBackend::window_info_from_hwnd(hwnd, state.0) {
                    state.1.push(info);
                }
                BOOL(1)
            }
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut _ as isize));
            Ok(ctx.1)
        }
    }

    fn foreground_window(&self) -> Result<Option<WindowInfo>> {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return Ok(None);
            }
            Ok(Self::window_info_from_hwnd(fg, fg))
        }
    }

    fn focus_window(&self, title_contains: &str) -> Result<WindowInfo> {
        let found = self.find_window(title_contains)?;
        let hwnd = HWND(found.handle as *mut _);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            if !wait_foreground(hwnd, Duration::from_millis(150)) {
                // Windows refuses focus changes from background processes; briefly sharing the
                // foreground thread's input state lifts that restriction.
                let me = GetCurrentThreadId();
                let fg_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
                let attached = fg_thread != 0
                    && fg_thread != me
                    && AttachThreadInput(me, fg_thread, true).as_bool();
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
                if attached {
                    let _ = AttachThreadInput(me, fg_thread, false);
                }
            }
        }
        // Reporting success here would send the next keystrokes to the wrong app.
        if !wait_foreground(hwnd, Duration::from_millis(300)) {
            return Err(anyhow!("Windows did not allow focusing '{}'", found.title));
        }
        Ok(found)
    }

    fn close_window(&self, title_contains: &str) -> Result<WindowInfo> {
        let found = self.find_window(title_contains)?;
        unsafe {
            PostMessageW(HWND(found.handle as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0))
                .with_context(|| format!("close '{}'", found.title))?;
        }
        Ok(found)
    }

    fn launch_app(&self, command: &str, args: &[String]) -> Result<()> {
        // ShellExecute resolves registered apps (msedge, winword) and URLs like `start` does, but
        // without cmd.exe: there, an `&` in a URL cut the URL short and ran the rest as a command.
        let command = command.trim().to_string();
        if command.is_empty() {
            return Err(anyhow!("launch_app: empty command"));
        }
        let params = args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ");
        let label = command.clone();
        // Shell extensions expect a single-threaded COM apartment, so use a dedicated thread.
        std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let file = HSTRING::from(command);
            let params = HSTRING::from(params);
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpFile: PCWSTR(file.as_ptr()),
                lpParameters: PCWSTR(params.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let res = ShellExecuteExW(&mut info);
            if com.is_ok() {
                CoUninitialize();
            }
            res
        })
        .join()
        .map_err(|_| anyhow!("launch thread panicked"))?
        .with_context(|| format!("launch '{}'", label))
    }

    fn capture_jpeg(&self, max_edge: u32, quality: u8) -> Result<CaptureResult> {
        let t0 = Instant::now();
        let (raw_w, raw_h, bgra) = unsafe {
            let width = GetSystemMetrics(SM_CXSCREEN);
            let height = GetSystemMetrics(SM_CYSCREEN);
            if width <= 0 || height <= 0 {
                return Err(anyhow!("invalid screen dimensions {}x{}", width, height));
            }
            let hdc_screen = GetDC(HWND::default());
            let hdc_mem = CreateCompatibleDC(hdc_screen);
            let hbm = CreateCompatibleBitmap(hdc_screen, width, height);
            let old = SelectObject(hdc_mem, hbm);
            let blit = BitBlt(hdc_mem, 0, 0, width, height, hdc_screen, 0, 0, SRCCOPY);

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = width;
            bmi.bmiHeader.biHeight = -height; // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;

            let mut buf = vec![0u8; (width * height * 4) as usize];
            SelectObject(hdc_mem, old); // GetDIBits requires the bitmap to be deselected
            let lines = GetDIBits(
                hdc_mem,
                hbm,
                0,
                height as u32,
                Some(buf.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            let _ = DeleteObject(hbm);
            let _ = DeleteDC(hdc_mem);
            ReleaseDC(HWND::default(), hdc_screen);
            blit.context("screen capture failed (is the screen locked?)")?;
            if lines == 0 {
                return Err(anyhow!("screen capture returned no pixels"));
            }
            (width as u32, height as u32, buf)
        };
        let grab_ms = t0.elapsed().as_millis() as u64;

        let t1 = Instant::now();
        let mut rgb = Vec::with_capacity((raw_w * raw_h * 3) as usize);
        for [b, g, r, _] in bgra.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[*r, *g, *b]);
        }
        let img = RgbImage::from_raw(raw_w, raw_h, rgb)
            .ok_or_else(|| anyhow!("failed to build RgbImage"))?;

        let (out_w, out_h, final_img) = if max_edge > 0 && (raw_w > max_edge || raw_h > max_edge) {
            let scale = (max_edge as f32) / (raw_w.max(raw_h) as f32);
            let nw = ((raw_w as f32) * scale).round().max(1.0) as u32;
            let nh = ((raw_h as f32) * scale).round().max(1.0) as u32;
            let resized = image::imageops::resize(&img, nw, nh, FilterType::Triangle);
            (nw, nh, resized)
        } else {
            (raw_w, raw_h, img)
        };

        let mut jpeg_bytes = Vec::with_capacity(64 * 1024);
        let mut enc = JpegEncoder::new_with_quality(&mut jpeg_bytes, quality);
        enc.encode(
            final_img.as_raw(),
            out_w,
            out_h,
            image::ExtendedColorType::Rgb8,
        )?;
        let encode_ms = t1.elapsed().as_millis() as u64;

        Ok(CaptureResult {
            width: out_w,
            height: out_h,
            grab_ms,
            encode_ms,
            jpeg_bytes,
        })
    }

    fn inspect_elements(&self, max_elements: usize) -> Result<Vec<UiElement>> {
        let uia = Self::create_uia()?;
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return Ok(Vec::new());
            }
            let root = uia.ElementFromHandle(fg)?;
            let cond = uia.CreateTrueCondition()?;
            let cache = uia.CreateCacheRequest()?;
            for prop in [
                UIA_NamePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_ControlTypePropertyId,
                UIA_BoundingRectanglePropertyId,
            ] {
                cache.AddProperty(prop)?;
            }
            let arr = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache)?;
            let len = arr.Length().unwrap_or(0).max(0) as usize;
            let mut out = Vec::with_capacity(len.min(max_elements));
            for i in 0..len {
                if out.len() >= max_elements {
                    break;
                }
                if let Ok(el) = arr.GetElement(i as i32) {
                    if let Some(ui) = Self::element_to_ui(&el, out.len() + 1, true) {
                        out.push(ui);
                    }
                }
            }
            Ok(out)
        }
    }

    fn element_at_point(&self, x: i32, y: i32) -> Result<Option<UiElement>> {
        let uia = Self::create_uia()?;
        unsafe {
            let el = uia.ElementFromPoint(POINT { x, y })?;
            Ok(Self::element_to_ui(&el, 0, false))
        }
    }

    fn find_element(&self, target: &UiTarget) -> Result<Option<UiElement>> {
        if target.automation_id.is_none() && target.name.is_none() {
            return Ok(None);
        }
        Ok(best_element_match(self.inspect_elements(3000)?, target))
    }

    fn read_window_text(&self, max_chars: usize) -> Result<String> {
        let elements = self.inspect_elements(500)?;
        let mut out = String::new();
        for el in elements.iter().filter(|el| el.name.chars().count() >= 3) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&el.name);
            if out.len() >= max_chars.saturating_mul(4) {
                break; // at most 4 bytes per char, so this is already enough text
            }
        }
        Ok(truncate_chars(&out, max_chars).to_string())
    }

    fn click(&self, x: i32, y: i32, button: &str, double_click: bool) -> Result<()> {
        let (down, up) = match button.trim().to_ascii_lowercase().as_str() {
            "left" | "" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            other => return Err(anyhow!("unsupported mouse button '{}'", other)),
        };
        let mut inputs = vec![mouse_input(x, y, 0, MOUSEEVENTF_MOVE)];
        for _ in 0..if double_click { 2 } else { 1 } {
            inputs.push(mouse_input(x, y, 0, down));
            inputs.push(mouse_input(x, y, 0, up));
        }
        send_inputs(&inputs)
    }

    fn type_text(&self, text: &str) -> Result<()> {
        let mut inputs = Vec::with_capacity(text.len() * 2);
        // "\r\n" must be one Enter, not two.
        for unit in text.replace("\r\n", "\n").encode_utf16() {
            if unit == b'\n' as u16 {
                inputs.push(vk_input(VK_RETURN, false));
                inputs.push(vk_input(VK_RETURN, true));
                continue;
            }
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: KEYEVENTF_UNICODE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
        send_inputs(&inputs)
    }

    fn press_chord(&self, chord: &str) -> Result<()> {
        let parts: Vec<&str> = chord.split('+').map(str::trim).filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Err(anyhow!("empty key chord"));
        }
        let mut vks = Vec::with_capacity(parts.len());
        for part in parts {
            vks.push(parse_vk(part)?);
        }
        // Pace modifier down -> key down/up -> modifier up slightly so Word/Edge/Notepad never drop chords.
        let mut result = Ok(());
        let mut held = Vec::with_capacity(vks.len());
        for &vk in &vks {
            result = send_inputs(&[vk_input(vk, false)]);
            if result.is_err() {
                break;
            }
            held.push(vk);
            std::thread::sleep(Duration::from_millis(18));
        }
        // Always release what was pressed, or a failed chord leaves Ctrl/Alt stuck down.
        for &vk in held.iter().rev() {
            let released = send_inputs(&[vk_input(vk, true)]);
            result = result.and(released);
            std::thread::sleep(Duration::from_millis(12));
        }
        result
    }

    fn scroll(&self, x: i32, y: i32, delta_y: i32) -> Result<()> {
        send_inputs(&[
            mouse_input(x, y, 0, MOUSEEVENTF_MOVE),
            mouse_input(x, y, delta_y, MOUSEEVENTF_WHEEL),
        ])
    }

    fn get_clipboard(&self) -> Result<String> {
        unsafe {
            open_clipboard()?;
            let result = (|| -> Result<String> {
                let handle = GetClipboardData(CF_UNICODETEXT).context("clipboard has no text")?;
                let ptr = GlobalLock(HGLOBAL(handle.0 as *mut _)) as *const u16;
                if ptr.is_null() {
                    return Ok(String::new());
                }
                let mut len = 0usize;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let text = String::from_utf16_lossy(slice);
                let _ = GlobalUnlock(HGLOBAL(handle.0 as *mut _));
                Ok(text)
            })();
            let _ = CloseClipboard();
            result
        }
    }

    fn set_clipboard(&self, text: &str) -> Result<()> {
        let wide: Vec<u16> = OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();
        unsafe {
            open_clipboard()?;
            let res = (|| -> Result<()> {
                EmptyClipboard().context("EmptyClipboard")?;
                let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes).context("GlobalAlloc")?;
                let ptr = GlobalLock(hmem) as *mut u16;
                if ptr.is_null() {
                    let _ = GlobalFree(hmem);
                    return Err(anyhow!("GlobalLock failed"));
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                // On success the system owns the memory; on failure it is still ours to free.
                if let Err(err) = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0 as *mut _)) {
                    let _ = GlobalFree(hmem);
                    return Err(err).context("SetClipboardData");
                }
                Ok(())
            })();
            let _ = CloseClipboard();
            res
        }
    }

    fn is_left_mouse_down(&self) -> bool {
        is_key_down(VK_LBUTTON.0)
    }

    fn is_right_mouse_down(&self) -> bool {
        is_key_down(VK_RBUTTON.0)
    }

    fn is_escape_down(&self) -> bool {
        is_key_down(VK_ESCAPE.0)
    }

    fn is_caps_lock_on(&self) -> bool {
        unsafe { GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0 }
    }

    fn is_password_focused(&self) -> bool {
        Self::create_uia()
            .and_then(|uia| unsafe { Ok(uia.GetFocusedElement()?.CurrentIsPassword()?.as_bool()) })
            .unwrap_or(false)
    }

    fn pressed_vks(&self) -> Vec<u16> {
        // Modifiers, Enter, Tab, Space, Backspace, Delete, navigation keys, punctuation
        const OTHER: &[u16] = &[
            0x08, 0x09, 0x0D, 0x10, 0x11, 0x12, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28,
            0x2D, 0x2E, 0x5B, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xC0, 0xDB, 0xDC, 0xDD, 0xDE,
        ];
        OTHER
            .iter()
            .copied()
            .chain(0x30..=0x39) // digits
            .chain(0x41..=0x5A) // letters
            .chain(0x60..=0x6F) // numpad
            .chain(0x70..=0x7B) // F1-F12
            .filter(|vk| is_key_down(*vk))
            .collect()
    }
}

fn best_element_match(elements: Vec<UiElement>, target: &UiTarget) -> Option<UiElement> {
    let aid = target.automation_id.as_deref().filter(|s| !s.is_empty());
    let name = target.name.as_deref().map(str::to_lowercase).filter(|s| !s.is_empty());
    elements
        .into_iter()
        .filter_map(|e| {
            let type_ok = target
                .control_type
                .as_ref()
                .is_none_or(|ct| e.control_type.eq_ignore_ascii_case(ct));
            let aid_ok = aid.is_some_and(|a| e.automation_id.eq_ignore_ascii_case(a));
            let el_name = e.name.to_lowercase();
            let exact = name.as_ref().is_some_and(|n| el_name == *n);
            let partial = name.as_ref().is_some_and(|n| el_name.contains(n.as_str()));
            // List rows often share one AutomationId, so an id that also matches by name wins.
            let rank = match (aid_ok, exact, partial, type_ok) {
                (true, true, _, _) => 0,
                (true, _, _, true) => 1,
                (true, _, _, false) => 2,
                (false, true, _, true) => 3,
                (false, _, true, true) => 4,
                _ => return None,
            };
            Some((rank, e))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, e)| e)
}

/// Without the extended flag these are treated as numpad keys, which breaks Shift+Arrow selection.
fn is_extended_key(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_PRIOR | VK_NEXT | VK_INSERT
            | VK_DELETE | VK_LWIN
    )
}

fn vk_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    if is_extended_key(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn parse_vk(raw: &str) -> Result<VIRTUAL_KEY> {
    let k = raw.to_ascii_lowercase();
    let vk = match k.as_str() {
        "ctrl" | "control" => VK_CONTROL,
        "alt" | "menu" => VK_MENU,
        "shift" => VK_SHIFT,
        "win" | "cmd" | "super" | "meta" => VK_LWIN,
        "enter" | "return" => VK_RETURN,
        "esc" | "escape" => VK_ESCAPE,
        "tab" => VK_TAB,
        "space" => VK_SPACE,
        "backspace" | "back" => VK_BACK,
        "delete" | "del" => VK_DELETE,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" | "pgup" => VK_PRIOR,
        "pagedown" | "pgdn" => VK_NEXT,
        "insert" | "ins" => VK_INSERT,
        ";" => VIRTUAL_KEY(0xBA),
        "=" | "plus" => VIRTUAL_KEY(0xBB),
        "," => VIRTUAL_KEY(0xBC),
        "-" | "minus" => VIRTUAL_KEY(0xBD),
        "." => VIRTUAL_KEY(0xBE),
        "/" => VIRTUAL_KEY(0xBF),
        "`" => VIRTUAL_KEY(0xC0),
        "[" => VIRTUAL_KEY(0xDB),
        "\\" => VIRTUAL_KEY(0xDC),
        "]" => VIRTUAL_KEY(0xDD),
        "'" => VIRTUAL_KEY(0xDE),
        s if function_key(s).is_some() => VIRTUAL_KEY(VK_F1.0 + function_key(s).unwrap_or(1) - 1),
        s if s.len() == 1 => {
            let b = s.as_bytes()[0].to_ascii_uppercase();
            if b.is_ascii_alphanumeric() {
                VIRTUAL_KEY(b as u16)
            } else {
                return Err(anyhow!("unsupported key '{}'", raw));
            }
        }
        _ => return Err(anyhow!("unsupported key '{}'", raw)),
    };
    Ok(vk)
}

/// "f5" -> 5, for F1..=F24
fn function_key(s: &str) -> Option<u16> {
    s.strip_prefix('f')?.parse().ok().filter(|n| (1..=24).contains(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(title: &str, process: &str) -> WindowInfo {
        WindowInfo {
            handle: 0,
            title: title.into(),
            process_name: process.into(),
            is_foreground: false,
        }
    }

    fn element(name: &str, control_type: &str, automation_id: &str) -> UiElement {
        UiElement {
            id: String::new(),
            name: name.into(),
            control_type: control_type.into(),
            automation_id: automation_id.into(),
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    }

    #[test]
    fn absolute_coordinates_land_on_the_exact_pixel() {
        for (origin, size) in [(0, 1920), (0, 1200), (-1920, 4480), (0, 1366)] {
            for px in origin..origin + size {
                let n = to_absolute(px, origin, size) as i64;
                assert_eq!((n * size as i64 / 65536) as i32 + origin, px);
            }
        }
    }

    #[test]
    fn arguments_are_quoted_for_windows() {
        assert_eq!(quote_arg("https://a.b/?x=1&y=2"), "https://a.b/?x=1&y=2");
        assert_eq!(quote_arg("two words"), "\"two words\"");
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_arg(r"C:\my dir\"), r#""C:\my dir\\""#);
        assert_eq!(quote_arg(""), "\"\"");
    }

    #[test]
    fn window_titles_beat_process_names() {
        let list = || {
            vec![
                window("Inbox", "word-helper.exe"),
                window("Draft - Word", "WINWORD.EXE"),
                window("Word", "x.exe"),
            ]
        };
        assert_eq!(best_window_match(list(), "word").unwrap().title, "Word");
        assert_eq!(best_window_match(list(), "draft").unwrap().title, "Draft - Word");
        assert_eq!(best_window_match(list(), "helper").unwrap().title, "Inbox");
        assert!(best_window_match(list(), "").is_none());
    }

    #[test]
    fn shared_automation_ids_are_told_apart_by_name() {
        let els = vec![element("Alice", "ListItem", "row"), element("Bob", "ListItem", "row")];
        let target = UiTarget {
            name: Some("Bob".into()),
            automation_id: Some("row".into()),
            ..Default::default()
        };
        assert_eq!(best_element_match(els, &target).unwrap().name, "Bob");
    }

    #[test]
    fn keys_parse() {
        assert_eq!(parse_vk("F11").unwrap().0, 0x7A);
        assert_eq!(parse_vk("f").unwrap().0, b'F' as u16);
        assert_eq!(parse_vk("-").unwrap().0, 0xBD);
        assert!(parse_vk("f99").is_err());
    }
}

use crate::{CaptureResult, DisplayInfo, OsBackend, UiElement, WindowInfo};
use anyhow::{anyhow, Context, Result};
use dive_core::skill::UiTarget;
use image::codecs::jpeg::JpegEncoder;
use image::{imageops::FilterType, RgbImage};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::process::Command;
use std::time::Instant;
use windows::core::Interface;
use windows::Win32::Foundation::{BOOL, HANDLE, HGLOBAL, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::ProcessStatus::GetModuleBaseNameW;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Descendants,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_F1, VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_HOME, VK_LBUTTON, VK_LEFT, VK_LWIN,
    VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetCursorPos, GetForegroundWindow, GetSystemMetrics,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SetForegroundWindow, ShowWindow, SM_CXSCREEN, SM_CYSCREEN, SW_RESTORE, WM_CLOSE,
};

const CF_UNICODETEXT: u32 = 13;

pub struct WindowsBackend;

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

    fn element_to_ui(el: &IUIAutomationElement, idx: usize) -> Option<UiElement> {
        unsafe {
            let rect = el.CurrentBoundingRectangle().ok()?;
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width <= 0 || height <= 0 {
                return None;
            }
            let name = el
                .CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default()
                .trim()
                .to_string();
            let automation_id = el
                .CurrentAutomationId()
                .map(|b| b.to_string())
                .unwrap_or_default()
                .trim()
                .to_string();
            let ct_id = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
            let control_type = control_type_name(ct_id).to_string();
            if name.is_empty() && automation_id.is_empty() {
                return None;
            }
            Some(UiElement {
                id: format!("e{}", idx),
                name,
                control_type,
                automation_id,
                x: rect.left,
                y: rect.top,
                width,
                height,
            })
        }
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

fn process_name_for_pid(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid).ok()?;
        let mut buf = [0u16; 260];
        let len = GetModuleBaseNameW(handle, None, &mut buf);
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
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
        let needle = title_contains.to_ascii_lowercase();
        let windows = self.list_windows()?;
        let found = windows
            .into_iter()
            .find(|w| {
                w.title.to_ascii_lowercase().contains(&needle)
                    || w.process_name.to_ascii_lowercase().contains(&needle)
            })
            .ok_or_else(|| anyhow!("No visible window matching '{}'", title_contains))?;

        unsafe {
            let hwnd = HWND(found.handle as *mut _);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(found)
    }

    fn close_window(&self, title_contains: &str) -> Result<WindowInfo> {
        let needle = title_contains.to_ascii_lowercase();
        let windows = self.list_windows()?;
        let found = windows
            .into_iter()
            .find(|w| {
                w.title.to_ascii_lowercase().contains(&needle)
                    || w.process_name.to_ascii_lowercase().contains(&needle)
            })
            .ok_or_else(|| anyhow!("No visible window matching '{}'", title_contains))?;

        unsafe {
            let hwnd = HWND(found.handle as *mut _);
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        Ok(found)
    }

    fn launch_app(&self, command: &str, args: &[String]) -> Result<()> {
        // Use cmd /C start "" so Windows resolves registered apps (msedge, winword, notepad) and URLs instantly.
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg("start").arg("").arg(command);
        for a in args {
            cmd.arg(a);
        }
        cmd.spawn()
            .with_context(|| format!("launch '{}' {:?}", command, args))?;
        Ok(())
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
            let _ = BitBlt(hdc_mem, 0, 0, width, height, hdc_screen, 0, 0, SRCCOPY);

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = width;
            bmi.bmiHeader.biHeight = -height; // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;

            let mut buf = vec![0u8; (width * height * 4) as usize];
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                height as u32,
                Some(buf.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            SelectObject(hdc_mem, old);
            let _ = DeleteObject(hbm);
            let _ = DeleteDC(hdc_mem);
            ReleaseDC(HWND::default(), hdc_screen);
            (width as u32, height as u32, buf)
        };
        let grab_ms = t0.elapsed().as_millis() as u64;

        let t1 = Instant::now();
        let mut rgb = Vec::with_capacity((raw_w * raw_h * 3) as usize);
        for px in bgra.chunks_exact(4) {
            rgb.push(px[2]);
            rgb.push(px[1]);
            rgb.push(px[0]);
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
            let arr = root.FindAll(TreeScope_Descendants, &cond)?;
            let len = arr.Length().unwrap_or(0).max(0) as usize;
            let mut out = Vec::with_capacity(len.min(max_elements));
            for i in 0..len {
                if out.len() >= max_elements {
                    break;
                }
                if let Ok(el) = arr.GetElement(i as i32) {
                    if let Some(ui) = Self::element_to_ui(&el, out.len() + 1) {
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
            Ok(Self::element_to_ui(&el, 0))
        }
    }

    fn find_element(&self, target: &UiTarget) -> Result<Option<UiElement>> {
        let elements = self.inspect_elements(400)?;
        // Priority 1: exact AutomationId match
        if let Some(aid) = &target.automation_id {
            if !aid.is_empty() {
                if let Some(found) = elements
                    .iter()
                    .find(|e| e.automation_id.eq_ignore_ascii_case(aid))
                {
                    return Ok(Some(found.clone()));
                }
            }
        }
        // Priority 2: name + optional control_type match
        if let Some(name) = &target.name {
            let needle = name.to_ascii_lowercase();
            // Exact name match first
            if let Some(found) = elements.iter().find(|e| {
                e.name.to_ascii_lowercase() == needle
                    && target
                        .control_type
                        .as_ref()
                        .map(|ct| e.control_type.eq_ignore_ascii_case(ct))
                        .unwrap_or(true)
            }) {
                return Ok(Some(found.clone()));
            }
            // Substring match fallback
            if let Some(found) = elements.iter().find(|e| {
                e.name.to_ascii_lowercase().contains(&needle)
                    && target
                        .control_type
                        .as_ref()
                        .map(|ct| e.control_type.eq_ignore_ascii_case(ct))
                        .unwrap_or(true)
            }) {
                return Ok(Some(found.clone()));
            }
        }
        Ok(None)
    }

    fn read_window_text(&self, max_chars: usize) -> Result<String> {
        let elements = self.inspect_elements(500)?;
        let mut out = String::new();
        for el in elements {
            if el.name.len() >= 3 {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&el.name);
                if out.len() >= max_chars {
                    out.truncate(max_chars);
                    break;
                }
            }
        }
        Ok(out)
    }

    fn click(&self, x: i32, y: i32, button: &str, double_click: bool) -> Result<()> {
        let disp = self.display_info()?;
        let nx = ((x as i64 * 65535) / (disp.width.max(1) as i64)) as i32;
        let ny = ((y as i64 * 65535) / (disp.height.max(1) as i64)) as i32;
        let (down_flag, up_flag) = if button.eq_ignore_ascii_case("right") {
            (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
        } else {
            (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
        };

        let make_mouse = |flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: nx,
                    dy: ny,
                    mouseData: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };

        let mut inputs = vec![
            make_mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE),
            make_mouse(down_flag | MOUSEEVENTF_ABSOLUTE),
            make_mouse(up_flag | MOUSEEVENTF_ABSOLUTE),
        ];
        if double_click {
            inputs.push(make_mouse(down_flag | MOUSEEVENTF_ABSOLUTE));
            inputs.push(make_mouse(up_flag | MOUSEEVENTF_ABSOLUTE));
        }

        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<()> {
        let mut inputs = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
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
        if !inputs.is_empty() {
            unsafe {
                SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            }
        }
        Ok(())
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
        unsafe {
            for &vk in &vks {
                let inp = [vk_input(vk, false)];
                SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
                std::thread::sleep(std::time::Duration::from_millis(18));
            }
            for &vk in vks.iter().rev() {
                let inp = [vk_input(vk, true)];
                SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
        }
        Ok(())
    }

    fn scroll(&self, x: i32, y: i32, delta_y: i32) -> Result<()> {
        let disp = self.display_info()?;
        let nx = ((x as i64 * 65535) / (disp.width.max(1) as i64)) as i32;
        let ny = ((y as i64 * 65535) / (disp.height.max(1) as i64)) as i32;
        let inputs = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: nx,
                        dy: ny,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: delta_y as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
        ];
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
        Ok(())
    }

    fn get_clipboard(&self) -> Result<String> {
        unsafe {
            OpenClipboard(HWND::default()).context("OpenClipboard")?;
            let result = (|| -> Result<String> {
                let handle = GetClipboardData(CF_UNICODETEXT).context("GetClipboardData")?;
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
            OpenClipboard(HWND::default()).context("OpenClipboard")?;
            let res = (|| -> Result<()> {
                EmptyClipboard().context("EmptyClipboard")?;
                let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes).context("GlobalAlloc")?;
                let ptr = GlobalLock(hmem) as *mut u16;
                if ptr.is_null() {
                    return Err(anyhow!("GlobalLock failed"));
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0 as *mut _))
                    .context("SetClipboardData")?;
                Ok(())
            })();
            let _ = CloseClipboard();
            res
        }
    }

    fn is_left_mouse_down(&self) -> bool {
        unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
    }

    fn is_escape_down(&self) -> bool {
        unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 }
    }

    fn pressed_vks(&self) -> Vec<u16> {
        let mut out = Vec::new();
        // Check modifiers, letters, digits, common punctuation, Enter, Tab, Space, Backspace, Delete, arrows
        let candidates: &[u16] = &[
            0x08, 0x09, 0x0D, 0x10, 0x11, 0x12, 0x20, 0x25, 0x26, 0x27, 0x28, 0x2E, 0x5B,
            0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xDB, 0xDC, 0xDD, 0xDE,
        ];
        unsafe {
            for &vk in candidates {
                if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                    out.push(vk);
                }
            }
            for vk in 0x30u16..=0x39u16 {
                if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                    out.push(vk);
                }
            }
            for vk in 0x41u16..=0x5Au16 {
                if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                    out.push(vk);
                }
            }
        }
        out
    }
}

fn vk_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { Default::default() },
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
        "f1" => VK_F1,
        "f2" => VK_F2,
        "f3" => VK_F3,
        "f4" => VK_F4,
        "f5" => VK_F5,
        "f12" => VK_F12,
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

// Keep unused Interface import quiet if not needed on some builds
#[allow(dead_code)]
fn _touch_interface<T: Interface>() {}

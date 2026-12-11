//! Windows: clicks, the pointer and keys for what's drawn into a recording
//! (docs/recording-tools.md, part 2) from low-level hooks (`WH_MOUSE_LL`,
//! and `WH_KEYBOARD_LL` only when keystrokes are on), on a thread of their
//! own with a message loop. Windows asks nothing for these hooks, so
//! keystrokes are explained by Aktar itself before they're first used. The
//! cameras for the webcam bubble come from Media Foundation.

use std::sync::mpsc::Sender;
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN,
};

use super::keys::{self, Modifiers};
use super::tools::Input;

/// Where the hooks send what they see (one recording at a time).
static SENDER: Mutex<Option<Sender<Input>>> = Mutex::new(None);

/// The hooks' thread; dropping it unhooks them and ends the thread.
pub struct Hook {
    thread_id: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: posting a message to a thread of ours by its ID.
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        SENDER.lock().unwrap().take();
    }
}

pub fn start(sender: Sender<Input>, keys: bool) -> Result<Hook, String> {
    *SENDER.lock().unwrap() = Some(sender);
    let (started, ready) = std::sync::mpsc::channel::<Result<u32, String>>();
    let thread = std::thread::spawn(move || {
        // SAFETY: the hooks are set and removed on this thread, which runs
        // the message loop they need; the procedures only read the structs
        // Windows hands them.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
            if mouse.is_null() {
                let _ = started.send(Err("SetWindowsHookExW(WH_MOUSE_LL) failed".into()));
                return;
            }
            let keyboard = if keys { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0) } else { std::ptr::null_mut() };
            let _ = started.send(Ok(GetCurrentThreadId()));
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            UnhookWindowsHookEx(mouse);
            if !keyboard.is_null() {
                UnhookWindowsHookEx(keyboard);
            }
        }
    });
    let thread_id = ready.recv().map_err(|error| error.to_string())??;
    Ok(Hook { thread_id, thread: Some(thread) })
}

fn send(input: Input) {
    if let Some(sender) = SENDER.lock().unwrap().as_ref() {
        let _ = sender.send(input);
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_MOUSE_LL, lparam points at an MSLLHOOKSTRUCT.
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        let (x, y) = (info.pt.x, info.pt.y);
        match wparam as u32 {
            WM_LBUTTONDOWN => send(Input::Down { x, y, right: false }),
            WM_RBUTTONDOWN => send(Input::Down { x, y, right: true }),
            WM_MOUSEMOVE => send(Input::Move { x, y }),
            _ => {}
        }
    }
    // SAFETY: passes the event on, as every hook must.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

fn held(key: u16) -> bool {
    // SAFETY: reads the key's state; no pointers.
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && (wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN) {
        // SAFETY: for WH_KEYBOARD_LL, lparam points at a KBDLLHOOKSTRUCT.
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if let Some(key) = keys::windows_key(info.vkCode) {
            let modifiers = Modifiers { ctrl: held(VK_CONTROL), alt: held(VK_MENU), shift: held(VK_SHIFT), meta: held(VK_LWIN) || held(VK_RWIN) };
            send(Input::Key { modifiers, key });
        }
    }
    // SAFETY: passes the event on, as every hook must.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// The cameras' friendly names, from Media Foundation.
pub fn cameras() -> Vec<String> {
    use windows::core::PWSTR;
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, MFCreateAttributes, MFEnumDeviceSources, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED};
    // SAFETY: COM on this thread for the enumeration, balanced below; the
    // array and strings Media Foundation allocates are freed after copying.
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let mut names = Vec::new();
        let mut attributes = None;
        if MFCreateAttributes(&mut attributes, 1).is_ok() {
            if let Some(attributes) = attributes {
                let mut sources: *mut Option<IMFActivate> = std::ptr::null_mut();
                let mut count = 0u32;
                if attributes.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID).is_ok()
                    && MFEnumDeviceSources(&attributes, &mut sources, &mut count).is_ok()
                    && !sources.is_null()
                {
                    for index in 0..count as usize {
                        let slot = sources.add(index);
                        if let Some(activate) = (*slot).as_ref() {
                            let mut name = PWSTR::null();
                            let mut length = 0u32;
                            if activate.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut name, &mut length).is_ok() {
                                names.push(name.to_string().unwrap_or_default());
                                CoTaskMemFree(Some(name.0 as *const _));
                            }
                        }
                        std::ptr::drop_in_place(slot);
                    }
                    CoTaskMemFree(Some(sources as *const _));
                }
            }
        }
        if com {
            CoUninitialize();
        }
        names.retain(|name| !name.is_empty());
        names.dedup();
        names
    }
}

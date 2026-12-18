use std::{
    cell::Cell,
    mem::size_of,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::{null, null_mut},
    sync::{OnceLock, mpsc},
    thread::{self, JoinHandle},
};

use anyhow::{Context, Result, anyhow, bail};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};

use crate::Action;

const WAKE: u32 = WM_APP + 1;
const TRAY_EVENT: u32 = WM_APP + 2;
const SHOW: usize = 1;
const QUIT: usize = 2;
// NIN_KEYSELECT = NIN_SELECT | NINF_KEY; windows-sys does not export this macro.
const KEY_SELECT: u32 = NIN_SELECT | 1;

pub(super) struct Tray {
    commands: mpsc::Sender<Command>,
    // A numeric handle is safe to send; it is used only by PostMessageW here.
    hwnd: usize,
    worker: Option<JoinHandle<Result<()>>>,
}

enum Command {
    Status(String),
    Notify(String),
    MenuLabels(&'static str, &'static str),
    Stop,
    #[cfg(test)]
    Inspect(mpsc::Sender<Snapshot>),
}

#[cfg(test)]
struct Snapshot {
    labels: (&'static str, &'static str),
    tooltip: [u16; 128],
    state: u32,
    flags: u32,
}

impl Tray {
    pub(super) fn start(
        en: bool,
        handle: impl Fn(Action) + Send + 'static,
        hidden: bool,
    ) -> Result<Self> {
        let (commands, receiver) = mpsc::channel();
        let (ready, initialized) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("reader-tray".into())
            .spawn(move || {
                let result = run(en, hidden, Box::new(handle), receiver, &ready);
                if let Err(error) = &result {
                    let _ = ready.send(Err(anyhow!("{error:#}")));
                }
                result
            })
            .context("Start Windows tray thread")?;
        match initialized.recv() {
            Ok(Ok(hwnd)) => Ok(Self {
                commands,
                hwnd,
                worker: Some(worker),
            }),
            result => {
                let _ = worker.join();
                match result {
                    Ok(Err(error)) => Err(error),
                    _ => bail!("Windows tray thread exited during startup"),
                }
            }
        }
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            // SAFETY: posting does not dereference the window handle or retain
            // Rust references. The owning thread keeps its window alive.
            unsafe { PostMessageW(self.hwnd as HWND, WAKE, 0, 0) };
        }
    }

    pub(super) fn set_menu_labels(&self, open: &'static str, quit: &'static str) {
        self.send(Command::MenuLabels(open, quit));
    }

    pub(super) fn status(&self, text: &str) {
        self.send(Command::Status(text.to_owned()));
    }

    pub(super) fn notify(&self, text: &str) {
        self.send(Command::Notify(text.to_owned()));
    }

    fn shutdown(&mut self) -> Result<()> {
        if let Some(worker) = self.worker.take() {
            self.send(Command::Stop);
            // A callback may cause the last Tray owner to be dropped on this
            // very thread. Let its loop finish after the callback returns.
            if worker.thread().id() != thread::current().id() {
                return worker
                    .join()
                    .map_err(|_| anyhow!("Windows tray thread panicked"))?;
            }
        }
        Ok(())
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

struct State {
    hwnd: HWND,
    data: Cell<NOTIFYICONDATAW>,
    added: Cell<bool>,
    stopping: Cell<bool>,
    taskbar_created: u32,
    labels: Cell<(&'static str, &'static str)>,
    handle: Box<dyn Fn(Action) + Send>,
    commands: mpsc::Receiver<Command>,
}

impl State {
    fn add(&self) -> Result<()> {
        let mut data = self.data.get();
        // SAFETY: data has the correct cbSize and live window/shared icon.
        if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
            bail!("Windows shell did not accept the tray icon");
        }
        self.added.set(true);
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // Require v4 because event decoding below uses that protocol.
        if unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) } == 0 {
            bail!("Windows shell did not accept tray protocol version 4");
        }
        Ok(())
    }

    fn remove(&self) -> Result<()> {
        if self.added.get() {
            // SAFETY: the owning window still exists during icon removal.
            if unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data.get()) } == 0 {
                bail!("Windows shell did not remove the tray icon");
            }
            self.added.set(false);
        }
        Ok(())
    }

    fn action(&self, action: Action) {
        if !self.stopping.get() {
            // Rust panics must never unwind across the Win32 callback ABI.
            let _ = catch_unwind(AssertUnwindSafe(|| (self.handle)(action)));
        }
    }

    fn commands(&self) {
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::MenuLabels(open, quit) => self.labels.set((open, quit)),
                Command::Status(text) => {
                    let mut data = self.data.get();
                    data.szTip = tooltip(&text);
                    self.data.set(data);
                    // A failed modification can occur while Explorer restarts;
                    // TaskbarCreated restores the latest saved tooltip.
                    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
                }
                Command::Notify(text) => {
                    // Send a one-shot balloon. Never store it in the state restored by Explorer.
                    let mut data = self.data.get();
                    data.uFlags = NIF_INFO;
                    data.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
                    data.szInfoTitle = wide_buffer("Noveloud");
                    data.szInfo = wide_buffer(&text);
                    // SAFETY: data holds a live tray HWND and inline UTF-16 buffers.
                    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
                }
                Command::Stop => {
                    self.stopping.set(true);
                    // Also unwind TrackPopupMenu if shutdown arrives while open.
                    unsafe {
                        EndMenu();
                        PostQuitMessage(0);
                    }
                    break;
                }
                #[cfg(test)]
                Command::Inspect(reply) => {
                    // Verify that the shell still recognizes the actual icon.
                    let data = self.data.get();
                    if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) } != 0 {
                        let _ = reply.send(Snapshot {
                            labels: self.labels.get(),
                            tooltip: data.szTip,
                            state: data.dwState,
                            flags: data.uFlags,
                        });
                    }
                }
            }
        }
    }

    fn menu(&self) {
        // Only called in response to a real shell context-menu event. No test
        // generates that event, foregrounds a window, or opens this menu.
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let (open, quit) = self.labels.get();
            let show = wide(open);
            let quit = wide(quit);
            if AppendMenuW(menu, MF_STRING, SHOW, show.as_ptr()) == 0
                || AppendMenuW(menu, MF_STRING, QUIT, quit.as_ptr()) == 0
            {
                DestroyMenu(menu);
                return;
            }
            let mut point = POINT::default();
            GetCursorPos(&mut point);
            SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                self.hwnd,
                null(),
            );
            DestroyMenu(menu);
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            match command as usize {
                SHOW => self.action(Action::Show),
                QUIT => self.action(Action::Quit),
                _ => {}
            }
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = self.remove();
        // Keep State alive through DestroyWindow's synchronous messages, but
        // remove its pointer first so no callback can observe partial cleanup.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: run installs a stable boxed State and clears it before destruction.
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const State;
    if let Some(state) = unsafe { pointer.as_ref() } {
        match message {
            WAKE => {
                state.commands();
                return 0;
            }
            TRAY_EVENT => {
                match (lparam as u32) & 0xffff {
                    NIN_SELECT | KEY_SELECT | NIN_BALLOONUSERCLICK => state.action(Action::Show),
                    WM_CONTEXTMENU => state.menu(),
                    _ => {}
                }
                return 0;
            }
            _ if message == state.taskbar_created => {
                state.added.set(false);
                let _ = state.add();
                return 0;
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn window_class() -> Result<u16> {
    static CLASS: OnceLock<Result<u16, String>> = OnceLock::new();
    CLASS
        .get_or_init(|| unsafe {
            let name = wide("Noveloud.ReaderTray");
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: GetModuleHandleW(null()),
                lpszClassName: name.as_ptr(),
                ..Default::default()
            };
            let atom = RegisterClassW(&class);
            if atom == 0 {
                Err(format!(
                    "Register tray window class: {}",
                    std::io::Error::last_os_error()
                ))
            } else {
                Ok(atom)
            }
        })
        .as_ref()
        .copied()
        .map_err(|error| anyhow!("{error}"))
}

fn run(
    en: bool,
    hidden: bool,
    handle: Box<dyn Fn(Action) + Send>,
    commands: mpsc::Receiver<Command>,
    ready: &mpsc::SyncSender<Result<usize>>,
) -> Result<()> {
    let class = window_class()?;
    // A hidden top-level window receives TaskbarCreated broadcasts, unlike a
    // message-only window. It is never shown or added to the taskbar.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class as usize as *const u16,
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(std::io::Error::last_os_error()).context("Create hidden tray window");
    }
    let data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP | NIF_STATE,
        uCallbackMessage: TRAY_EVENT,
        // MAKEINTRESOURCEW(1) is the icon group in app/windows.rc. Standalone
        // hosts such as the tray test binary may have no resource section.
        hIcon: unsafe {
            let icon = LoadIconW(GetModuleHandleW(null()), std::ptr::without_provenance(1));
            if icon.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                icon
            }
        },
        dwState: if hidden { NIS_HIDDEN } else { 0 },
        dwStateMask: NIS_HIDDEN,
        szTip: tooltip(if en {
            "Noveloud — Ready"
        } else {
            "Noveloud — Sẵn sàng"
        }),
        ..Default::default()
    };
    // LoadIconW returns a shared icon and must not be destroyed by this crate.
    let state = Box::new(State {
        hwnd,
        data: Cell::new(data),
        added: Cell::new(false),
        stopping: Cell::new(false),
        taskbar_created: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
        labels: Cell::new(if en {
            ("Open Studio", "Quit")
        } else {
            ("Mở Studio", "Thoát")
        }),
        handle,
        commands,
    });
    if data.hIcon.is_null() || state.taskbar_created == 0 {
        bail!("Initialize tray icon or Explorer restart message failed");
    }
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*state as *const State) as isize) };
    state.add()?;
    if ready.send(Ok(hwnd as usize)).is_err() {
        return Ok(());
    }
    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        match result {
            -1 => return Err(std::io::Error::last_os_error()).context("Read tray event"),
            0 => break,
            _ => unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            },
        }
    }
    // Explicit removal lets the lifecycle test verify the shell's result.
    state.remove()?;
    Ok(())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn tooltip(text: &str) -> [u16; 128] {
    wide_buffer(text)
}

fn wide_buffer<const N: usize>(text: &str) -> [u16; N] {
    let mut output = [0; N];
    let mut length = 0;
    for character in text.chars().take_while(|&character| character != '\0') {
        let count = character.len_utf16();
        if length + count >= output.len() {
            break;
        }
        character.encode_utf16(&mut output[length..length + count]);
        length += count;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    #[test]
    fn windows_hidden_icon_add_update_remove() -> Result<()> {
        let actions = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&actions);
        let mut tray = Tray::start(
            false,
            move |_| {
                observed.fetch_add(1, Ordering::SeqCst);
            },
            true,
        )?;
        let hwnd = tray.hwnd as HWND;
        assert_ne!(unsafe { IsWindow(hwnd) }, 0);
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        tray.set_menu_labels("Studio を表示", "終了");
        tray.status("Đang đọc 日本語 🎧");
        let (reply, received) = mpsc::channel();
        tray.send(Command::Inspect(reply));
        let data = received.recv_timeout(Duration::from_secs(5))?;
        assert_eq!(data.labels, ("Studio を表示", "終了"));
        assert_eq!(data.tooltip, tooltip("Đang đọc 日本語 🎧"));
        assert_eq!(data.state & NIS_HIDDEN, NIS_HIDDEN);
        assert_eq!(data.flags & NIF_INFO, 0);
        // shutdown joins the owner thread and fails if NIM_DELETE failed.
        tray.shutdown()?;
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        assert_eq!(actions.load(Ordering::SeqCst), 0);
        Ok(())
    }

    #[test]
    fn windows_drop_removes_window_and_activation_reaches_callback() -> Result<()> {
        let (sent, received) = mpsc::channel();
        let tray = Tray::start(
            true,
            move |action| {
                let _ = sent.send(action);
            },
            true,
        )?;
        let hwnd = tray.hwnd as HWND;
        // Simulate activation without cursor movement, menu, or foregrounding.
        assert_ne!(
            unsafe { PostMessageW(hwnd, TRAY_EVENT, 0, NIN_SELECT as isize) },
            0
        );
        assert_eq!(received.recv_timeout(Duration::from_secs(5))?, Action::Show);
        drop(tray);
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        Ok(())
    }

    #[test]
    fn tooltip_truncates_without_splitting_surrogates() {
        let text = format!("{}🎧", "a".repeat(126));
        let data = tooltip(&text);
        assert_eq!(data[126], 0);
        assert_eq!(String::from_utf16(&data[..126]).unwrap(), "a".repeat(126));
        let data = tooltip(&"🎧".repeat(64));
        assert_eq!(String::from_utf16(&data[..126]).unwrap(), "🎧".repeat(63));
        assert_eq!(tooltip("a\0hidden"), tooltip("a"));
    }
}

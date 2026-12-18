//! Windows system tray on a dedicated thread, independent of the GUI toolkit.
//!
//! Keep `Tray` alive for as long as the icon should exist. Callbacks run on the
//! tray thread: enqueue GUI work onto the GUI event loop and return promptly.
//! `Action::Quit` is a request; the application remains responsible for stopping
//! jobs and dropping the tray. Only explicit completion notifications request a balloon.

/// An application action requested through the tray.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Show,
    Quit,
}

/// Owns the tray icon and its Windows event-loop thread.
pub struct Tray {
    #[cfg(windows)]
    inner: windows::Tray,
}

impl Tray {
    /// Add the icon, waiting until Windows accepts it. `en` selects English;
    /// `false` selects Vietnamese. Startup errors are returned to the caller.
    ///
    /// Callback panics are contained at the Windows callback boundary. A callback
    /// must not synchronously wait for work on a thread that is dropping `Tray`.
    pub fn start(en: bool, handle: impl Fn(Action) + Send + 'static) -> anyhow::Result<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: windows::Tray::start(en, handle, false)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (en, handle);
            anyhow::bail!("System tray integration is only supported on Windows")
        }
    }

    /// Best effort. The Windows notification settings determine visibility.
    pub fn notify(&self, text: &str) {
        #[cfg(windows)]
        self.inner.notify(text);
        #[cfg(not(windows))]
        let _ = text;
    }

    /// Supply localized menu captions without restarting the Windows tray thread.
    pub fn set_menu_labels(&self, open: &'static str, quit: &'static str) {
        #[cfg(windows)]
        self.inner.set_menu_labels(open, quit);
        #[cfg(not(windows))]
        let _ = (open, quit);
    }

    /// Queue a tooltip update. Text is truncated at a UTF-16 character boundary
    /// to Windows' 127-unit limit; embedded NUL ends the tooltip. Updates after
    /// the event loop exits are ignored. This never opens a popup or balloon.
    pub fn status(&self, text: &str) {
        #[cfg(windows)]
        self.inner.status(text);
        #[cfg(not(windows))]
        let _ = text;
    }
}

#[cfg(windows)]
mod windows;

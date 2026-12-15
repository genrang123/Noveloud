# reader-tray

Windows native system tray using `windows-sys`, with its own hidden window and
message-loop thread. No GUI toolkit dependency.

```rust,ignore
use reader_tray::{Action, Tray};

let tray = Tray::start(true, move |action| {
    // This callback runs on the tray thread. Send into the GUI event loop.
    match action {
        Action::Show => { /* request opening Studio */ }
        Action::Quit => { /* request orderly application shutdown */ }
    }
})?;
tray.status("StoryAudiobook — Exporting chapter 3");
// Retain tray for the application's lifetime. Drop removes the icon, destroys
// its hidden window, and joins its thread.
```

`en = true` selects English menu labels; `false` selects Vietnamese. Activation
requests `Show`; the context menu offers Open Studio and Quit. Quit only calls
the handler: the application owns shutdown policy. Keep callbacks short and
forward GUI changes to the GUI thread. Do not wait inside a callback for another
thread that is dropping the tray. Callback panics are caught at the Win32
boundary. Drop on the tray thread queues cleanup without attempting a self-join.

`start` returns thread/window/shell registration errors. `status` is asynchronous
and best effort; tooltips are safely truncated to 127 UTF-16 units. Explorer's
`TaskbarCreated` broadcast restores the icon and latest status after a restart.
The icon currently uses Windows' shared application icon. No notification
balloons are used. Other platforms return an unsupported-platform startup error.

Windows release tests add a hidden shell icon, update its Unicode tooltip,
confirm the shell still accepts modifications, remove it, and verify its hidden
window is gone. A separate test posts an activation message and checks callback
and Drop behavior. Tests never open menus, show windows, move the cursor, or
change system settings. They require a running Windows shell. Interactive menu
selection and an actual Explorer restart remain manual checks.

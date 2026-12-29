//! Win32 owns the message pump. A single worker performs bounded loopback
//! requests; polling stops when the window is minimized. Closing the control
//! panel never sends a command to SteamVR.
use crate::{
    art,
    drawing::{Dib, wide},
    host::{Check, Command, Host, State, directory},
    locale::{Key, Language},
    panel::{Action, Dialog, Effect, H, Hit, Panel, W},
};
use anyhow::{Context, Result, ensure};
use std::{
    cell::RefCell,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
const REPLY: u32 = WM_APP + 17;
const INPUT: u32 = WM_APP + 18;
const LEAVE: u32 = 0x02a3;
const STYLE: WINDOW_STYLE = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
const APPLICATION: &str = "PlumeVR";
enum Work {
    Command(Command),
    Visible(bool),
}
struct Update {
    result: Result<State>,
    action: Option<Command>,
}
struct Desktop {
    panel: Panel,
    root: PathBuf,
    surface: Dib,
    hero: tiny_skia::Pixmap,
    scale: f32,
    hits: Vec<Hit>,
    dirty: bool,
    down: Option<Action>,
    tx: SyncSender<Work>,
    rx: Receiver<Update>,
}

fn next_poll(state: &State) -> Option<Duration> {
    // Nothing can connect until the user finishes setup. Refresh, restore
    // and all commands still wake the worker immediately.
    if !state.installed || !state.runtime || !state.registered || state.conflict {
        None
    } else {
        Some(Duration::from_secs(if state.running || state.launching {
            1
        } else {
            4
        }))
    }
}

fn worker(hwnd: usize, path: PathBuf, rx: Receiver<Work>, tx: SyncSender<Update>) {
    let mut interval = Some(Duration::ZERO);
    let mut host = None;
    let mut visible = true;
    let mut failed = false;
    let mut initial = true;
    loop {
        let msg = if let Some(delay) = interval.filter(|_| visible) {
            rx.recv_timeout(delay)
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        let action = match msg {
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => None,
            Ok(Work::Visible(show)) => {
                visible = show;
                if !visible {
                    continue;
                }
                None
            }
            Ok(Work::Command(c)) => Some(c),
        };
        let action = action.or_else(|| initial.then_some(Command::Refresh));
        initial = false;
        let result = (|| -> Result<State> {
            if host.is_none() || matches!(action, Some(Command::Refresh)) {
                host = Some(Host::new(path.clone())?);
            }
            let h = host.as_mut().unwrap();
            if let Some(ref cmd) = action {
                h.execute(cmd.clone())
            } else {
                h.status(false)
            }
        })();
        interval = match &result {
            Ok(s) => next_poll(s),
            Err(_) => Some(Duration::from_secs(5)),
        };
        if result.is_err() && failed && action.is_none() {
            continue;
        }
        failed = result.is_err();
        if tx.send(Update { result, action }).is_err() {
            break;
        }
        // No pointers are transferred in window messages.
        if unsafe { PostMessageW(hwnd as HWND, REPLY, 0, 0) } == 0 {
            break;
        }
    }
}

impl Desktop {
    fn invalidate(&mut self, h: HWND) {
        self.dirty = true;
        unsafe {
            InvalidateRect(h, null(), 0);
        }
    }
    fn render(&mut self) {
        if !self.dirty {
            return;
        }
        self.hits = self.surface.draw(&self.panel, self.scale, &self.hero).0;
        self.dirty = false;
    }
    fn handle_update(&mut self, h: HWND) {
        while let Ok(update) = self.rx.try_recv() {
            let done = update.action.is_some();
            if done {
                self.panel.busy = false;
            }
            match update.result {
                Ok(mut s) => {
                    if self.panel.state.devices != s.devices {
                        self.down = None;
                    }
                    // Irrelevant metrics must not repaint settings or the headset list.
                    let old_metrics = self.panel.state.metrics;
                    let metrics = s.metrics;
                    if !matches!(self.panel.page, Key::Home | Key::Stats)
                        || self.panel.dialog.is_some()
                    {
                        s.metrics = old_metrics;
                    }
                    let changed = self.panel.state != s || done;
                    s.metrics = metrics;
                    let sample = update.action.is_none();
                    let redraw =
                        changed || self.panel.page == Key::Stats && s.streaming() && sample;
                    self.panel.update(s, sample);
                    if matches!(update.action, Some(Command::Tune(_))) {
                        self.panel.go(Key::Quality);
                        self.panel.notice = Some(Key::Saved);
                        unsafe {
                            SetTimer(h, 1, 4200, None);
                        }
                    }
                    if redraw {
                        self.invalidate(h);
                    }
                }
                Err(err) => {
                    eprintln!("{err:#}");
                    self.panel.error(match err.downcast_ref::<Check>() {
                        Some(Check::Session) => Key::SessionHint,
                        Some(Check::Restart) => Key::RestartCheckHint,
                        None => Key::FailHint,
                    });
                    self.invalidate(h);
                }
            }
        }
    }
    fn trigger(&mut self, h: HWND, a: Action) {
        match self.panel.click(a) {
            Effect::Idle => {}
            Effect::Prompt => {
                // A modal dialog runs a nested pump. End this mutable borrow first.
                unsafe {
                    PostMessageW(h, INPUT, 0, 0);
                }
            }
            Effect::Run(cmd) => {
                if self.tx.try_send(Work::Command(cmd)).is_err() {
                    self.panel.busy = false;
                    self.panel.error(Key::FailHint);
                }
            }
            Effect::Save(lang) => {
                if lang.save(&self.root).is_err() {
                    self.panel.error(Key::ReadOnly);
                }
            }
            Effect::Export => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                let name = format!("plume-stats-{now}.json");
                let saved =
                    self.panel.history.report().and_then(|data| {
                        crate::storage::atomic(&self.root.join(&name), &data, false)
                    });
                if saved.is_ok() {
                    self.panel.dialog = Some(Dialog {
                        title: Key::Exported,
                        body: Key::ExportHint,
                        detail: name,
                        command: None,
                    });
                } else {
                    self.panel.error(Key::ReadOnly);
                }
            }
        }
        self.invalidate(h);
    }
    fn hit(&self, lp: LPARAM) -> Option<Action> {
        let x = (lp as i16) as f32 / self.scale;
        let y = ((lp >> 16) as i16) as f32 / self.scale;
        self.hits
            .iter()
            .rev()
            .find(|q| q.contains(x, y))
            .map(|q| q.action)
    }
    fn key(&mut self, h: HWND, key: u16) {
        match key {
            VK_ESCAPE if self.panel.dialog.is_some() => self.trigger(h, Action::Cancel),
            VK_ESCAPE if self.panel.page == Key::Advanced => {
                self.trigger(h, Action::Nav(Key::Settings))
            }
            VK_ESCAPE => {
                self.panel.go(Key::Home);
                self.invalidate(h);
            }
            VK_F5 => self.trigger(h, Action::Refresh),
            VK_RETURN | VK_SPACE => {
                if let Some(a) = self.panel.focus {
                    self.trigger(h, a);
                }
            }
            VK_TAB | VK_DOWN | VK_UP | VK_LEFT | VK_RIGHT if !self.hits.is_empty() => {
                let prev = matches!(key, VK_UP | VK_LEFT)
                    || (key == VK_TAB && unsafe { GetKeyState(VK_SHIFT as i32) } < 0);
                let mut actions = Vec::with_capacity(self.hits.len());
                for hit in &self.hits {
                    if !actions.contains(&hit.action) {
                        actions.push(hit.action);
                    }
                }
                let pos = actions.iter().position(|&a| Some(a) == self.panel.focus);
                let size = actions.len();
                let next = if prev {
                    (pos.unwrap_or(0) + size - 1) % size
                } else {
                    pos.map_or(0, |i| (i + 1) % size)
                };
                self.panel.focus = Some(actions[next]);
                self.invalidate(h);
            }
            _ => {}
        }
    }
}

fn dimensions(dpi: u32) -> (f32, i32, i32, RECT) {
    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
    }
    let max_w = (work.right - work.left - 40) as f32 / W;
    let max_h = (work.bottom - work.top - 80) as f32 / H;
    let s = (dpi as f32 / 96.).min(max_w).min(max_h).clamp(0.65, 3.0);
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (W * s).round() as i32,
        bottom: (H * s).round() as i32,
    };
    unsafe {
        AdjustWindowRectExForDpi(&mut rect, STYLE, 0, 0, dpi);
    }
    (s, rect.right - rect.left, rect.bottom - rect.top, work)
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // The RefCell is boxed in run_inner for the lifetime of the window. Some
    // Win32 calls send nested messages synchronously; never alias mutable state.
    unsafe {
        if msg == WM_DESTROY {
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            return 0;
        }
        let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const RefCell<Desktop>;
        let Some(storage) = ptr.as_ref() else {
            return DefWindowProcW(h, msg, w, l);
        };
        if msg == INPUT {
            let Ok(ui) = storage.try_borrow() else {
                return 0;
            };
            let lang = ui.panel.lang;
            drop(ui);
            let input = crate::manual::prompt(h, lang, false);
            if let Ok(mut ui) = storage.try_borrow_mut() {
                match input {
                    Ok(Some(target)) => ui.panel.pair_manually(target),
                    Ok(None) => return 0,
                    Err(_) => ui.panel.error(Key::FailHint),
                }
                ui.invalidate(h);
            }
            return 0;
        }
        let Ok(mut ui) = storage.try_borrow_mut() else {
            return DefWindowProcW(h, msg, w, l);
        };
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                ui.render();
                ui.surface.blit(dc);
                EndPaint(h, &ps);
            }
            WM_DPICHANGED => {
                let (s, width, height, _) = dimensions((w & 0xffff) as u32);
                if let Ok(surface) = Dib::new((W * s).round() as i32, (H * s).round() as i32) {
                    ui.scale = s;
                    ui.surface = surface;
                    ui.hero = art::horizon(s);
                    ui.invalidate(h);
                    if let Some(rect) = (l as *const RECT).as_ref() {
                        drop(ui);
                        SetWindowPos(
                            h,
                            null_mut(),
                            rect.left,
                            rect.top,
                            width,
                            height,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
            WM_SETTINGCHANGE => {
                if ui.panel.language == Language::Auto {
                    ui.panel.lang = Language::Auto.resolve();
                    ui.invalidate(h);
                }
            }
            WM_SETCURSOR if (l & 0xffff) as u32 == HTCLIENT => {
                SetCursor(LoadCursorW(
                    null_mut(),
                    if ui.panel.hover.is_some() {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    },
                ));
                return 1;
            }
            WM_MOUSEMOVE => {
                let hit = ui.hit(l);
                if hit != ui.panel.hover {
                    ui.panel.hover = hit;
                    ui.invalidate(h);
                    SetCursor(LoadCursorW(
                        null_mut(),
                        if hit.is_some() { IDC_HAND } else { IDC_ARROW },
                    ));
                }
                let mut event = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut event);
            }
            LEAVE => {
                ui.panel.hover = None;
                ui.down = None;
                ui.invalidate(h);
            }
            WM_LBUTTONDOWN => {
                ui.down = ui.hit(l);
            }
            WM_LBUTTONUP => {
                if let Some(a) = ui.down.take()
                    && ui.hit(l) == Some(a)
                {
                    ui.trigger(h, a);
                }
            }
            WM_KEYDOWN => {
                if (l & (1 << 30)) == 0 || w as u16 == VK_TAB {
                    ui.key(h, w as u16);
                }
            }
            WM_SIZE => {
                let _ = ui.tx.try_send(Work::Visible(w as u32 != SIZE_MINIMIZED));
            }
            WM_TIMER if w == 2 => {
                KillTimer(h, 2);
                drop(ui);
                DestroyWindow(h);
            }
            WM_TIMER => {
                KillTimer(h, w);
                ui.panel.notice = None;
                ui.invalidate(h);
            }
            REPLY => {
                ui.handle_update(h);
                if IsWindowVisible(h) == 0 {
                    ui.render();
                }
            }
            WM_CLOSE => {
                if !ui.panel.busy {
                    drop(ui);
                    DestroyWindow(h);
                }
            }
            _ => {
                drop(ui);
                return DefWindowProcW(h, msg, w, l);
            }
        }
    }
    0
}

pub fn run() -> Result<()> {
    let root = directory()?;
    run_inner(root, false)
}

pub fn check_hidden(root: PathBuf) -> Result<()> {
    run_inner(root, true)
}

fn run_inner(root: PathBuf, hidden: bool) -> Result<()> {
    let mut panel = Panel::new(Language::load(&root));
    panel.busy = true;
    // The UI thread alone owns all HWND and GDI state.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null());
        let class = wide("PlumeVR.HostPanel.v1");
        let mut icon = LoadIconW(instance, 101_usize as *const u16);
        if icon.is_null() {
            icon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        ensure!(RegisterClassW(&wc) != 0, "Failed to register the window");
        let (s, width, height, area) = dimensions(GetDpiForSystem());
        let (tx, requests) = mpsc::sync_channel(8);
        let (updates, rx) = mpsc::sync_channel(4);
        let app = Box::new(RefCell::new(Desktop {
            panel,
            root: root.clone(),
            scale: s,
            surface: Dib::new((W * s).round() as i32, (H * s).round() as i32)?,
            hero: art::horizon(s),
            hits: Vec::new(),
            dirty: true,
            tx,
            rx,
            down: None,
        }));
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            wide(APPLICATION).as_ptr(),
            STYLE,
            (area.left + area.right - width) / 2,
            (area.top + area.bottom - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        ensure!(!h.is_null(), "Cannot create window");
        SetWindowLongPtrW(
            h,
            GWLP_USERDATA,
            app.as_ref() as *const RefCell<Desktop> as isize,
        );
        let id = h as usize;
        let task = thread::Builder::new()
            .name("plume-control".into())
            .spawn(move || worker(id, root, requests, updates))
            .context("Cannot start controller")?;
        if hidden {
            app.borrow_mut().render();
            ensure!(
                SetTimer(h, 2, 6500, None) != 0,
                "Cannot schedule the hidden check"
            );
        } else {
            ShowWindow(h, SW_SHOWNORMAL);
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(app);
        let _ = task.join();
        UnregisterClassW(class.as_ptr(), instance);
    }
    Ok(())
}

pub fn failed() {
    let lang = Language::Auto.resolve();
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(lang.t(Key::FailHint)).as_ptr(),
            wide(APPLICATION).as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_unregistered_panel_has_no_timer() {
        let mut s = State {
            installed: true,
            runtime: true,
            ..State::default()
        };
        assert_eq!(next_poll(&s), None);
        s.registered = true;
        assert_eq!(next_poll(&s), Some(Duration::from_secs(4)));
        s.running = true;
        assert_eq!(next_poll(&s), Some(Duration::from_secs(1)));
        s.conflict = true;
        assert_eq!(next_poll(&s), None);
    }
}

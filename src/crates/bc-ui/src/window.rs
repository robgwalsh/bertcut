//! The window: a handle, a message loop, and nothing else of its own.
//!
//! Everything a message means is decided by [`Shell`]; this file's whole job is to turn
//! Win32's messages into the calls a harness makes directly. It is deliberately the thin
//! end, because it is the only part of the interface a scripted run cannot reach.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bc_app::{Editor, TaskQueue};
use bc_core::input::{EditorKey as K, EditorModifiers};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_BACK,
    VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GetClientRect, GetMessageW, HCURSOR, HTCLIENT, IDC_ARROW, IDC_CROSS,
    IDC_HAND, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDYES, IsIconic,
    KillTimer, LoadCursorW, LoadIconW, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MINMAXINFO, MSG,
    MessageBoxW, PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_QUIT, WM_SETCURSOR,
    WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::d2d::{Graphics, Surface};
use crate::geometry::Point;
use crate::scene::Scene;
use crate::shell::{Cursor, KeyPress, Shell};

/// Something finished on another thread and the editor has tasks to run.
const WM_WAKE: u32 = WM_APP + 1;

/// Another thread wants a word with the window itself.
const WM_CALL: u32 = WM_APP + 2;

/// Declared with the common controls, which nothing else here needs.
const WM_MOUSELEAVE: u32 = 0x02A3;

const TIMER_AUTOSAVE: usize = 1;
const TIMER_WAKE: usize = 2;

/// The window's size as it starts, in device-independent pixels.
const START_SIZE: (i32, i32) = (1180, 760);
const MIN_SIZE: (i32, i32) = (760, 460);

type Call = Box<dyn FnOnce(&mut Editor, &mut Shell) + Send>;

/// The window, as another thread may hold it: enough to wake it and to ask it for something.
#[derive(Clone)]
pub struct Remote {
    hwnd: isize,
    calls: Arc<Mutex<Vec<Call>>>,
}

impl Remote {
    /// The handle, for a dialog that wants an owner.
    pub fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    /// Runs `call` on the window's thread, between two messages.
    pub fn post(&self, call: impl FnOnce(&mut Editor, &mut Shell) + Send + 'static) {
        self.calls.lock().unwrap().push(Box::new(call));
        self.notify(WM_CALL);
    }

    fn notify(&self, message: u32) {
        // SAFETY: posting to a window that has since closed fails and is ignored.
        let _ = unsafe { PostMessageW(Some(self.hwnd()), message, WPARAM(0), LPARAM(0)) };
    }

    /// Comes forward, as a second launch asks the first to: launching the app twice is
    /// asking to see it.
    pub fn bring_forward(&self) {
        let hwnd = self.hwnd();

        // SAFETY: plain calls on a handle; a closed window makes them fail quietly.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }

            let _ = SetForegroundWindow(hwnd);
        }
    }
}

struct State {
    editor: Editor,
    shell: Shell,
    graphics: Graphics,
    surface: Option<Surface>,
    queue: Arc<TaskQueue>,
    calls: Arc<Mutex<Vec<Call>>>,
    scene: Scene,
    scale: f64,
    tracking: bool,

    /// A key that meant something has a character message following it, which would
    /// otherwise reach the default handler and be answered with a beep.
    swallow_char: bool,
}

pub struct AppWindow {
    hwnd: HWND,
    queue: Arc<TaskQueue>,
    calls: Arc<Mutex<Vec<Call>>>,

    // A window belongs to the thread that made it.
    _not_send: std::marker::PhantomData<*const ()>,
}

thread_local! {
    /// The one window's state. A thread-local rather than a pointer in the window's user
    /// data, so a message arriving while another is being handled — a message box pumps
    /// them — finds the state borrowed and is turned away instead of aliasing it.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

impl AppWindow {
    /// Makes the window, hidden and empty. `icon` is the resource id of the application's
    /// icon in this executable, if it has one.
    pub fn create(title: &str, icon: Option<u16>) -> Result<Self> {
        // SAFETY: ordinary window creation. The class's procedure is `window_proc` below and
        // the strings outlive the calls that read them.
        unsafe {
            // Before any window exists, and harmless when a manifest already said so.
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hIcon: icon
                    .and_then(|id| {
                        LoadIconW(Some(instance), PCWSTR(id as usize as *const u16)).ok()
                    })
                    .unwrap_or_default(),
                lpszClassName: w!("BertCutWindow"),
                ..Default::default()
            };

            // Zero when the class is already registered, which a second window in one
            // process finds and is fine.
            RegisterClassExW(&class);

            let dpi = GetDpiForSystem();
            let style = WS_OVERLAPPEDWINDOW;
            // The size is the window's outer one, as it always was.
            let (width, height) = (
                START_SIZE.0 * dpi as i32 / 96,
                START_SIZE.1 * dpi as i32 / 96,
            );

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BertCutWindow"),
                &HSTRING::from(title),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )?;

            let remote_hwnd = hwnd.0 as isize;
            let queue = Arc::new(TaskQueue::new(move || {
                let _ = PostMessageW(
                    Some(HWND(remote_hwnd as *mut _)),
                    WM_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }));

            Ok(Self {
                hwnd,
                queue,
                calls: Arc::default(),
                _not_send: std::marker::PhantomData,
            })
        }
    }

    /// Where background work posts back to: what the editor is built with.
    pub fn queue(&self) -> Arc<TaskQueue> {
        Arc::clone(&self.queue)
    }

    pub fn remote(&self) -> Remote {
        Remote {
            hwnd: self.hwnd.0 as isize,
            calls: Arc::clone(&self.calls),
        }
    }

    /// Hands the window what it shows. Until this it answers nothing.
    pub fn attach(&self, editor: Editor, shell: Shell) -> Result<()> {
        let graphics = Graphics::new()?;

        // SAFETY: a live window handle.
        let scale = f64::from(unsafe { GetDpiForWindow(self.hwnd) }) / 96.0;

        STATE.with_borrow_mut(|state| {
            *state = Some(State {
                editor,
                shell,
                graphics,
                surface: None,
                queue: Arc::clone(&self.queue),
                calls: Arc::clone(&self.calls),
                scene: Scene::new(),
                scale,
                tracking: false,
                swallow_char: false,
            });
        });

        with_state(self.hwnd, |state, hwnd| {
            state.resize(hwnd);
            state.after(hwnd);
        });

        Ok(())
    }

    /// Reaches the editor and the shell, on the window's own thread.
    pub fn with<T>(&self, call: impl FnOnce(&mut Editor, &mut Shell) -> T) -> Option<T> {
        with_state(self.hwnd, |state, hwnd| {
            let result = call(&mut state.editor, &mut state.shell);
            state.after(hwnd);
            result
        })
    }

    /// Delivers a message as Windows would, for a test that has no pointer to move.
    #[doc(hidden)]
    pub fn send(&self, message: u32, wparam: usize, lparam: isize) -> isize {
        // SAFETY: a live window handle, and a message this window's procedure handles.
        unsafe {
            SendMessageW(
                self.hwnd,
                message,
                Some(WPARAM(wparam)),
                Some(LPARAM(lparam)),
            )
            .0
        }
    }

    /// Puts the window on screen.
    pub fn show(&self) {
        // SAFETY: a live window handle.
        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOW) };
    }

    /// Runs until the window closes, and returns the exit code.
    ///
    /// Sleeps in `GetMessage` whenever nothing is moving. While the transport runs or an
    /// entrance is still rising it advances once per composition instead — `DwmFlush` blocks
    /// until the compositor's next pass — so frames land in step with the display rather
    /// than racing it from a timer.
    pub fn run(&self) -> i32 {
        let mut message = MSG::default();

        // SAFETY: the standard loop; `message` is a valid place to write one.
        unsafe {
            loop {
                let moving = with_state(self.hwnd, |state, _| state.is_moving()).unwrap_or(false);

                if !moving {
                    if !GetMessageW(&mut message, None, 0, 0).as_bool() {
                        return message.wParam.0 as i32;
                    }

                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                    continue;
                }

                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    if message.message == WM_QUIT {
                        return message.wParam.0 as i32;
                    }

                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }

                with_state(self.hwnd, |state, hwnd| {
                    state.editor.tick();
                    state.after(hwnd);
                    state.paint(hwnd);
                });

                let _ = DwmFlush();
            }
        }
    }
}

impl Drop for AppWindow {
    fn drop(&mut self) {
        // SAFETY: destroying a window this thread made; already gone is fine.
        let _ = unsafe { DestroyWindow(self.hwnd) };
        STATE.with_borrow_mut(|state| *state = None);
    }
}

/// Runs `call` with the state, unless there is none yet or a message is already inside it.
fn with_state<T>(hwnd: HWND, call: impl FnOnce(&mut State, HWND) -> T) -> Option<T> {
    STATE.with(|state| {
        let mut state = state.try_borrow_mut().ok()?;
        Some(call(state.as_mut()?, hwnd))
    })
}

impl State {
    fn is_moving(&self) -> bool {
        !self.editor.is_stopped()
            || self
                .shell
                .next_wake()
                .is_some_and(|at| at <= Instant::now())
    }

    fn client(hwnd: HWND) -> (u32, u32) {
        let mut rect = RECT::default();

        // SAFETY: `rect` is a valid place to write one.
        let _ = unsafe { GetClientRect(hwnd, &mut rect) };
        (
            (rect.right - rect.left).max(0) as u32,
            (rect.bottom - rect.top).max(0) as u32,
        )
    }

    fn resize(&mut self, hwnd: HWND) {
        let (width, height) = Self::client(hwnd);

        if width == 0 || height == 0 {
            return;
        }

        if let Some(surface) = &mut self.surface
            && surface.resize(width, height, self.scale).is_err()
        {
            self.surface = None;
        }

        self.shell.set_size(
            &mut self.editor,
            &self.graphics,
            f64::from(width) / self.scale,
            f64::from(height) / self.scale,
            self.scale,
        );
    }

    /// What follows anything that may have changed the editor: take the changes in, ask
    /// whatever the shell wants asked, and arrange to be woken for what is due later.
    fn after(&mut self, hwnd: HWND) {
        loop {
            if self.shell.sync(&mut self.editor) {
                invalidate(hwnd);
            }

            let Some(prompt) = self.shell.take_prompt() else {
                break;
            };

            // It defaults to No: these are the only buttons in the app that destroy work,
            // and each sits a few pixels from one that does not.
            // SAFETY: the strings outlive the call. The box pumps messages while it is up;
            // they find the state borrowed and wait.
            let answer = unsafe {
                MessageBoxW(
                    Some(hwnd),
                    &HSTRING::from(prompt.text()),
                    w!("BertCut"),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                )
            };

            self.shell.answer(&mut self.editor, prompt, answer == IDYES);
            invalidate(hwnd);

            // Whatever finished behind the box found the window busy and was not run.
            // SAFETY: a live window handle.
            let _ = unsafe { PostMessageW(Some(hwnd), WM_WAKE, WPARAM(0), LPARAM(0)) };
        }

        // SAFETY: timers on a live window; killing one that is not set fails quietly.
        unsafe {
            match self.editor.autosave_due() {
                Some(due) => {
                    SetTimer(Some(hwnd), TIMER_AUTOSAVE, millis_until(due), None);
                }
                None => {
                    let _ = KillTimer(Some(hwnd), TIMER_AUTOSAVE);
                }
            }

            match self.shell.next_wake() {
                Some(at) if at > Instant::now() => {
                    SetTimer(Some(hwnd), TIMER_WAKE, millis_until(at), None);
                }
                _ => {
                    let _ = KillTimer(Some(hwnd), TIMER_WAKE);
                }
            }
        }
    }

    fn paint(&mut self, hwnd: HWND) {
        let (width, height) = Self::client(hwnd);

        if width == 0 || height == 0 {
            return;
        }

        if self.surface.is_none() {
            self.surface = self
                .graphics
                .for_window(hwnd, width, height, self.scale)
                .ok();
        }

        let Some(surface) = &mut self.surface else {
            return;
        };

        self.scene.draws.clear();
        self.shell
            .paint(&self.editor, &self.graphics, &mut self.scene);

        let video = self.editor.current_frame().map(|lease| &**lease);

        // The target is lost on a display change or a driver restart. It is made again on
        // the next paint, which this asks for.
        if self.graphics.paint(surface, &self.scene, video).is_err() {
            self.surface = None;
            invalidate(hwnd);
        }
    }

    fn point(&self, lparam: LPARAM) -> Point {
        let x = (lparam.0 & 0xFFFF) as i16;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16;

        Point::new(f64::from(x) / self.scale, f64::from(y) / self.scale)
    }
}

fn invalidate(hwnd: HWND) {
    // SAFETY: a live window handle; the whole client area.
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

fn millis_until(at: Instant) -> u32 {
    at.saturating_duration_since(Instant::now())
        .as_millis()
        .clamp(1, 60_000) as u32
}

fn is_down(key: u16) -> bool {
    // SAFETY: reads this thread's keyboard state.
    unsafe { GetKeyState(i32::from(key)) < 0 }
}

fn modifiers() -> EditorModifiers {
    let mut bits = 0;

    for (key, modifier) in [
        (VK_SHIFT, EditorModifiers::SHIFT),
        (VK_CONTROL, EditorModifiers::CONTROL),
        (VK_MENU, EditorModifiers::ALT),
    ] {
        if is_down(key.0) {
            bits |= modifier.bits();
        }
    }

    EditorModifiers::from_bits(bits)
}

/// The edge where Windows' keyboard becomes the editor's.
///
/// The key map carries its own key enum so it stays testable and free of a platform; this
/// is the one place that knows about both. The dispatcher and the Controls page both
/// translate through here, so a key that can be pressed is a key that can be bound.
pub fn translate(virtual_key: u32) -> K {
    const LETTERS: [K; 26] = [
        K::A,
        K::B,
        K::C,
        K::D,
        K::E,
        K::F,
        K::G,
        K::H,
        K::I,
        K::J,
        K::K,
        K::L,
        K::M,
        K::N,
        K::O,
        K::P,
        K::Q,
        K::R,
        K::S,
        K::T,
        K::U,
        K::V,
        K::W,
        K::X,
        K::Y,
        K::Z,
    ];
    const DIGITS: [K; 10] = [
        K::D0,
        K::D1,
        K::D2,
        K::D3,
        K::D4,
        K::D5,
        K::D6,
        K::D7,
        K::D8,
        K::D9,
    ];
    const FUNCTIONS: [K; 12] = [
        K::F1,
        K::F2,
        K::F3,
        K::F4,
        K::F5,
        K::F6,
        K::F7,
        K::F8,
        K::F9,
        K::F10,
        K::F11,
        K::F12,
    ];

    match virtual_key {
        0x20 => K::Space,
        0x25 => K::Left,
        0x27 => K::Right,
        0x26 => K::Up,
        0x28 => K::Down,
        0x24 => K::Home,
        0x23 => K::End,
        0x0D => K::Enter,
        0x1B => K::Escape,
        0x2E => K::Delete,
        0x2D => K::Insert,
        0x09 => K::Tab,
        0x21 => K::PageUp,
        0x22 => K::PageDown,

        0x41..=0x5A => LETTERS[(virtual_key - 0x41) as usize],
        0x30..=0x39 => DIGITS[(virtual_key - 0x30) as usize],
        0x60..=0x69 => DIGITS[(virtual_key - 0x60) as usize],
        0x70..=0x7B => FUNCTIONS[(virtual_key - 0x70) as usize],

        0xBD | 0x6D => K::Minus,
        0xBB | 0x6B => K::Equals,
        0xE2 | 0xDC => K::Backslash,
        0xBC => K::Comma,
        0xBE => K::Period,
        0xBA => K::Semicolon,
        0xDE => K::Quote,
        0xDB => K::LeftBracket,
        0xDD => K::RightBracket,
        0xBF => K::Slash,
        0xC0 => K::Backtick,

        _ => K::None,
    }
}

/// True for the modifier keys themselves, which are never a binding on their own.
fn is_modifier(virtual_key: u32) -> bool {
    matches!(virtual_key, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn cursor(cursor: Cursor) -> HCURSOR {
    let name = match cursor {
        Cursor::Arrow => IDC_ARROW,
        Cursor::Hand => IDC_HAND,
        Cursor::Cross => IDC_CROSS,
        Cursor::Move => IDC_SIZEALL,
        Cursor::SizeWestEast => IDC_SIZEWE,
        Cursor::SizeNorthSouth => IDC_SIZENS,
        Cursor::SizeDown => IDC_SIZENWSE,
        Cursor::SizeUp => IDC_SIZENESW,
    };

    // SAFETY: a system cursor, which is never freed.
    unsafe { LoadCursorW(None, name).unwrap_or_default() }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let handled = with_state(hwnd, |state, hwnd| {
        state.handle(hwnd, message, wparam, lparam)
    })
    .flatten();

    match handled {
        Some(result) => result,

        // SAFETY: the arguments are the ones this procedure was called with.
        None => unsafe {
            if message == WM_DESTROY {
                PostQuitMessage(0);
            }

            DefWindowProcW(hwnd, message, wparam, lparam)
        },
    }
}

impl State {
    /// `None` hands the message to the default procedure.
    fn handle(
        &mut self,
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        const DONE: Option<LRESULT> = Some(LRESULT(0));

        match message {
            WM_WAKE => {
                self.queue.run_pending(&mut self.editor);
                self.after(hwnd);
                DONE
            }

            WM_CALL => {
                let calls = std::mem::take(&mut *self.calls.lock().unwrap());

                for call in calls {
                    call(&mut self.editor, &mut self.shell);
                }

                self.after(hwnd);
                DONE
            }

            WM_TIMER => {
                // Whichever it was, both are asked: each is cheap and re-arms itself in
                // `after` if it is still owed.
                self.editor.poll();
                invalidate(hwnd);
                self.after(hwnd);
                DONE
            }

            WM_PAINT => {
                self.paint(hwnd);

                // SAFETY: a live window handle; the whole client area was just drawn.
                let _ = unsafe { ValidateRect(Some(hwnd), None) };
                DONE
            }

            // Every pixel is painted by the scene, so erasing first would only flicker.
            WM_ERASEBKGND => Some(LRESULT(1)),

            WM_SIZE => {
                self.resize(hwnd);
                self.after(hwnd);
                invalidate(hwnd);
                DONE
            }

            WM_DPICHANGED => {
                self.scale = f64::from((wparam.0 & 0xFFFF) as u32) / 96.0;

                // SAFETY: for this message `lparam` points at the rectangle Windows suggests.
                unsafe {
                    let suggested = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }

                self.resize(hwnd);
                self.after(hwnd);
                invalidate(hwnd);
                DONE
            }

            WM_GETMINMAXINFO => {
                // SAFETY: for this message `lparam` points at the structure to fill in.
                let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                info.ptMinTrackSize = POINT {
                    x: (f64::from(MIN_SIZE.0) * self.scale) as i32,
                    y: (f64::from(MIN_SIZE.1) * self.scale) as i32,
                };
                DONE
            }

            // Alt turns a keystroke into a system one, and the real key still arrives in
            // `wparam`; without taking both, every Alt chord would be a key nothing is
            // bound to.
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let virtual_key = wparam.0 as u32;
                let press = KeyPress {
                    key: translate(virtual_key),
                    modifiers: modifiers(),
                    is_repeat: lparam.0 & (1 << 30) != 0,
                    is_modifier: is_modifier(virtual_key),
                    backspace: virtual_key == u32::from(VK_BACK.0),
                };

                let meant = self.shell.key_down(&mut self.editor, press);
                self.swallow_char = meant;
                self.after(hwnd);

                // Anything that meant nothing goes on to Windows, which is how Alt+F4 and
                // the system menu still work.
                meant.then_some(LRESULT(0))
            }

            WM_KEYUP | WM_SYSKEYUP => {
                let meant = self
                    .shell
                    .key_up(&mut self.editor, translate(wparam.0 as u32));
                self.after(hwnd);
                meant.then_some(LRESULT(0))
            }

            WM_CHAR | WM_SYSCHAR if self.swallow_char => DONE,

            WM_LBUTTONDOWN => {
                // SAFETY: a live window handle. Capture is what lets a drag leave the window.
                unsafe { SetCapture(hwnd) };

                let point = self.point(lparam);
                self.shell.pointer_down(&mut self.editor, point);
                self.after(hwnd);
                invalidate(hwnd);
                DONE
            }

            WM_MOUSEMOVE => {
                if !self.tracking {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };

                    // SAFETY: `track` is a valid, sized structure.
                    self.tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                }

                let point = self.point(lparam);
                self.shell
                    .pointer_move(&mut self.editor, point, is_down(VK_SHIFT.0));
                self.after(hwnd);
                invalidate(hwnd);
                DONE
            }

            WM_LBUTTONUP => {
                // SAFETY: releasing a capture this window may no longer hold is harmless.
                let _ = unsafe { ReleaseCapture() };

                let point = self.point(lparam);
                self.shell.pointer_up(&mut self.editor, point);
                self.after(hwnd);
                invalidate(hwnd);
                DONE
            }

            WM_MOUSELEAVE => {
                self.tracking = false;
                self.shell.pointer_leave();
                self.after(hwnd);
                invalidate(hwnd);
                DONE
            }

            WM_MOUSEWHEEL => {
                // The one mouse message that arrives in screen coordinates.
                let mut at = POINT {
                    x: i32::from((lparam.0 & 0xFFFF) as i16),
                    y: i32::from(((lparam.0 >> 16) & 0xFFFF) as i16),
                };

                // SAFETY: `at` is a valid place to convert in.
                let _ = unsafe { ScreenToClient(hwnd, &mut at) };

                let point = Point::new(f64::from(at.x) / self.scale, f64::from(at.y) / self.scale);
                let delta = i32::from(((wparam.0 >> 16) & 0xFFFF) as i16);

                self.shell.wheel(&mut self.editor, point, delta);
                self.after(hwnd);
                invalidate(hwnd);
                DONE
            }

            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                let mut at = POINT::default();

                // SAFETY: `at` is a valid place to write the pointer's position and convert it.
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at);
                    let _ = ScreenToClient(hwnd, &mut at);

                    let point =
                        Point::new(f64::from(at.x) / self.scale, f64::from(at.y) / self.scale);
                    SetCursor(Some(cursor(self.shell.cursor(&self.editor, point))));
                }

                Some(LRESULT(1))
            }

            WM_CLOSE => {
                // What autosave had not got to yet is written now, and the decoders are let
                // go of before the window is.
                self.editor.flush_session();
                self.surface = None;
                None
            }

            _ => None,
        }
    }
}

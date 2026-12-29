//! The window: shows what [`App`] draws and tells it what the person does.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use accesskit_winit::WindowEvent as ReaderEvent;
use softbuffer::{Context, Surface};
use vello_cpu::Pixmap;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy, OwnedDisplayHandle};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Fullscreen, Icon, Window, WindowId};

use self::voice::Voice;
use crate::app::{App, Input, Key, Request, Spoken};
use crate::canvas::Rect;
use crate::library::Folders;

mod spoken;
mod voice;

type Error = Box<dyn std::error::Error>;

/// Sent to the window from other threads.
#[derive(Debug)]
enum Message {
    /// Some work has finished.
    Work,
    Add(Vec<PathBuf>),
    Dictionary(PathBuf),
    Cover(String, PathBuf),
    /// From a screen reader.
    Reader(accesskit_winit::WindowEvent),
    /// A sentence was read aloud, or could not be.
    Spoken(u32, Spoken),
    /// Something went wrong, in words for the person.
    Notice(String),
    /// A dialog was closed.
    Answered,
}

impl From<accesskit_winit::Event> for Message {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Reader(event.window_event)
    }
}

struct Shown {
    /// Tells screen readers what is in the window.
    readers: accesskit_winit::Adapter,
    window: Rc<Window>,
    surface: Surface<OwnedDisplayHandle, Rc<Window>>,
}

struct Desk {
    app: App,
    context: Context<OwnedDisplayHandle>,
    proxy: EventLoopProxy<Message>,
    shown: Option<Shown>,
    frame: Pixmap,
    modifiers: ModifiersState,
    /// Opened when it is first needed. It holds what was copied from here.
    clipboard: Option<arboard::Clipboard>,
    voice: Voice,
    /// A dialog is open. There is never more than one.
    is_asking: bool,
    /// Where the window of an input method was last placed.
    caret_area: Option<Rect>,
    /// Reported while a page could not be shown.
    failure: Option<Error>,
}

/// Open the window and run until it is closed.
pub fn run(folders: Folders, files: Vec<PathBuf>) -> Result<(), Error> {
    let events = EventLoop::<Message>::with_user_event().build()?;
    let proxy = events.create_proxy();
    let wake = {
        let proxy = proxy.clone();
        Arc::new(move || {
            let _ = proxy.send_event(Message::Work);
        })
    };
    let mut app = App::new(folders, wake)?;
    app.can_drop = can_drop(&events);
    if files.is_empty() {
        app.resume();
    }
    app.add(files);
    let context = Context::new(events.owned_display_handle())?;
    let mut desk = Desk {
        app,
        context,
        proxy,
        shown: None,
        frame: Pixmap::new(1, 1),
        modifiers: ModifiersState::empty(),
        clipboard: None,
        voice: Voice::default(),
        is_asking: false,
        caret_area: None,
        failure: None,
    };
    events.run_app(&mut desk)?;
    desk.failure.map_or(Ok(()), Err)
}

/// Files cannot be dropped on a Wayland window yet.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn can_drop<T>(events: &EventLoop<T>) -> bool {
    !winit::platform::wayland::EventLoopExtWayland::is_wayland(events)
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn can_drop<T>(_: &EventLoop<T>) -> bool {
    true
}

fn icon(file: &[u8]) -> Option<Icon> {
    let picture = crate::covers::decode(file)?.to_rgba8();
    let (width, height) = picture.dimensions();
    Icon::from_rgba(picture.into_raw(), width, height).ok()
}

/// Windows shrinks a large icon badly, so give it the ones drawn for the sizes it shows.
#[cfg(windows)]
fn set_icons(window: &Window) {
    use winit::platform::windows::WindowExtWindows;
    let nearest = |points: f64| -> &[u8] {
        match (points * window.scale_factor()) as u32 {
            ..24 => include_bytes!("../assets/icon-16.png"),
            24..32 => include_bytes!("../assets/icon-24.png"),
            32..48 => include_bytes!("../assets/icon-32.png"),
            48..64 => include_bytes!("../assets/icon-48.png"),
            _ => include_bytes!("../assets/icon-64.png"),
        }
    };
    window.set_window_icon(icon(nearest(16.0)));
    window.set_taskbar_icon(icon(nearest(32.0)));
}

impl Desk {
    fn open(&mut self, events: &ActiveEventLoop) -> Result<Shown, Error> {
        let attributes = Window::default_attributes()
            .with_title("Kruthi")
            // Shown once screen readers can be told about it.
            .with_visible(false)
            .with_window_icon(icon(include_bytes!("../assets/icon-256.png")))
            .with_inner_size(LogicalSize::new(1440.0, 900.0))
            .with_min_inner_size(LogicalSize::new(720.0, 560.0));
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            // The same name as the desktop file, which gives the window its icon.
            attributes.with_name("kruthi", "kruthi")
        };
        let window = Rc::new(events.create_window(attributes)?);
        #[cfg(windows)]
        set_icons(&window);
        let readers =
            accesskit_winit::Adapter::with_event_loop_proxy(events, &window, self.proxy.clone());
        window.set_visible(true);
        window.set_ime_allowed(true);
        let surface = Surface::new(&self.context, Rc::clone(&window))?;
        Ok(Shown { readers, window, surface })
    }

    fn draw(&mut self) -> Result<(), Error> {
        let Some(shown) = &mut self.shown else { return Ok(()) };
        let size = shown.window.inner_size();
        let limit = u32::from(u16::MAX);
        let (width, height) = (size.width.min(limit), size.height.min(limit));
        let (Some(w), Some(h)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
            return Ok(()); // Minimised.
        };
        let pixels = (width as u16, height as u16);
        if (self.frame.width(), self.frame.height()) != pixels {
            self.frame = Pixmap::new(pixels.0, pixels.1);
        }
        let again = self.app.draw(&mut self.frame, shown.window.scale_factor() as f32);
        shown.surface.resize(w, h)?;
        let mut buffer = shown.surface.buffer_mut()?;
        for (to, from) in buffer.iter_mut().zip(self.frame.data()) {
            *to = u32::from_be_bytes([0, from.r, from.g, from.b]);
        }
        shown.window.pre_present_notify();
        buffer.present()?;
        if let Some(caret) = self.app.caret_area.filter(|c| self.caret_area != Some(*c)) {
            let (at, size) =
                (LogicalPosition::new(caret.x, caret.y), LogicalSize::new(caret.w, caret.h));
            shown.window.set_ime_cursor_area(at, size);
            self.caret_area = Some(caret);
        }
        if again {
            shown.window.request_redraw();
        } else if self.app.is_described() {
            let (app, scale) = (&mut self.app, shown.window.scale_factor());
            shown.readers.update_if_active(|| spoken::tree(app.describe(), scale));
        }
        Ok(())
    }

    fn redraw(&self) {
        if let Some(shown) = &self.shown {
            shown.window.request_redraw();
        }
    }

    fn input(&mut self, input: Input, events: &ActiveEventLoop) {
        self.app.input(input);
        let mut had_requests = false;
        for request in std::mem::take(&mut self.app.requests) {
            had_requests = true;
            self.answer(request, events);
        }
        if had_requests || self.app.take_dirty() {
            self.redraw();
        }
    }

    fn answer(&mut self, request: Request, events: &ActiveEventLoop) {
        let Some(shown) = &self.shown else { return };
        let is_question = !matches!(
            request,
            Request::OpenAddress(_)
                | Request::Copy(_)
                | Request::Say(_)
                | Request::Hush
                | Request::Paste
                | Request::OpenFolder(_)
                | Request::ToggleFullScreen
                | Request::Quit
        );
        if is_question && std::mem::replace(&mut self.is_asking, true) {
            return;
        }
        let dialog = rfd::FileDialog::new().set_parent(shown.window.as_ref());
        let proxy = self.proxy.clone();
        // Dialogs wait for the person, so they wait on a thread of their own. On a Mac they
        // must be opened by this one.
        let ask = |question: Box<dyn FnOnce() -> Option<Message> + Send>| {
            let answer = move || {
                if let Some(message) = question() {
                    let _ = proxy.send_event(message);
                }
                let _ = proxy.send_event(Message::Answered);
            };
            if cfg!(target_os = "macos") {
                answer();
            } else {
                std::thread::spawn(answer);
            }
        };
        match request {
            Request::PickFiles => {
                let dialog = dialog
                    .set_title("Add books")
                    .add_filter("Books", &["epub", "EPUB", "dictionary"]);
                ask(Box::new(|| dialog.pick_files().map(Message::Add)));
            }
            Request::PickDictionary => {
                let dialog = dialog
                    .set_title("Choose the dictionary")
                    .add_filter("Dictionaries", &["dictionary", "zip"]);
                ask(Box::new(|| dialog.pick_file().map(Message::Dictionary)));
            }
            Request::PickFolder => {
                let dialog = dialog.set_title("Add the books in a folder");
                ask(Box::new(|| dialog.pick_folder().map(|f| Message::Add(vec![f]))));
            }
            Request::PickPicture(id) => {
                let kinds = &["jpg", "jpeg", "png", "webp", "gif"];
                let dialog = dialog.set_title("Choose a cover").add_filter("Pictures", kinds);
                ask(Box::new(|| dialog.pick_file().map(|f| Message::Cover(id, f))));
            }
            Request::SaveText { name, text } => {
                let dialog = dialog.set_title("Save your notes").set_file_name(name);
                ask(Box::new(move || {
                    let err = std::fs::write(dialog.save_file()?, text).err()?;
                    Some(Message::Notice(format!("The file could not be written ({err}).")))
                }));
            }
            Request::Copy(text) => {
                let copied = self.clipboard().map(|c| c.set_text(text));
                if !matches!(copied, Some(Ok(()))) {
                    self.app.notice("The words could not be copied.".into());
                }
            }
            Request::Paste => {
                // Nothing happens if there is no text to paste.
                if let Some(Ok(text)) = self.clipboard().map(arboard::Clipboard::get_text) {
                    self.app.input(Input::Text(text));
                }
            }
            Request::OpenAddress(address) => open_address(&address),
            Request::Say(speech) => {
                let proxy = self.proxy.clone();
                self.voice.say(speech, move |id, how| {
                    let _ = proxy.send_event(Message::Spoken(id, how));
                });
            }
            Request::Hush => self.voice.hush(),
            Request::OpenFolder(folder) => {
                let program = if cfg!(target_os = "macos") {
                    "open"
                } else if cfg!(target_os = "windows") {
                    "explorer"
                } else {
                    "xdg-open"
                };
                if !run_beside(std::process::Command::new(program).arg(folder)) {
                    self.app.notice("The folder could not be opened.".into());
                }
            }
            Request::ToggleFullScreen => {
                let is_full = shown.window.fullscreen().is_some();
                shown.window.set_fullscreen((!is_full).then_some(Fullscreen::Borderless(None)));
            }
            Request::Quit => events.exit(),
        }
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    fn update_cursor(&self) {
        let Some(shown) = &self.shown else { return };
        shown.window.set_cursor(if self.app.is_on_field() {
            CursorIcon::Text
        } else if self.app.is_on_button() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        });
    }
}

/// Open a web or mail address from a book in the app that is meant for it.
///
/// The engine only passes on addresses that are safe to open. This looks again, as they
/// come from a file that anyone can have made.
fn open_address(address: &str) {
    let start = address.split(':').next().unwrap_or_default().to_ascii_lowercase();
    if !["http", "https", "mailto", "tel"].contains(&start.as_str()) {
        return;
    }
    let (program, before): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(target_os = "windows") {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else {
        ("xdg-open", &[])
    };
    run_beside(std::process::Command::new(program).args(before).arg(address));
}

/// Start another program. Returns whether it is there.
fn run_beside(command: &mut std::process::Command) -> bool {
    let Ok(mut child) = command.spawn() else { return false };
    // Waited for on another thread, so that it does not linger after it ends.
    std::thread::spawn(move || child.wait());
    true
}

fn named_key(key: &NamedKey, shift: bool) -> Option<Key> {
    Some(match key {
        NamedKey::ArrowLeft if shift => Key::SelectLeft,
        NamedKey::ArrowLeft => Key::Left,
        NamedKey::ArrowRight if shift => Key::SelectRight,
        NamedKey::ArrowRight => Key::Right,
        NamedKey::ArrowUp if shift => Key::SelectUp,
        NamedKey::ArrowUp => Key::Up,
        NamedKey::ArrowDown if shift => Key::SelectDown,
        NamedKey::ArrowDown => Key::Down,
        NamedKey::PageUp => Key::PageUp,
        NamedKey::PageDown => Key::PageDown,
        NamedKey::Home if shift => Key::SelectHome,
        NamedKey::Home => Key::Home,
        NamedKey::End if shift => Key::SelectEnd,
        NamedKey::End => Key::End,
        NamedKey::Enter => Key::Enter,
        NamedKey::Escape => Key::Escape,
        NamedKey::Backspace => Key::Backspace,
        NamedKey::Delete => Key::Delete,
        NamedKey::Tab if shift => Key::BackTab,
        NamedKey::Tab => Key::Tab,
        NamedKey::F11 => Key::FullScreen,
        _ => return None,
    })
}

impl ApplicationHandler<Message> for Desk {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.shown.is_some() {
            return;
        }
        match self.open(events) {
            Ok(shown) => self.shown = Some(shown),
            Err(err) => {
                self.failure = Some(err);
                events.exit();
            }
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) && self.app.tick() {
            self.redraw();
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, message: Message) {
        let mut changed = true;
        match message {
            Message::Work => {
                changed = self.app.tick();
            }
            Message::Add(files) => self.app.add(files),
            Message::Dictionary(file) => self.app.add_dictionary(file),
            Message::Cover(id, file) => self.app.choose_cover(&id, &file),
            Message::Reader(event) => match event {
                ReaderEvent::InitialTreeRequested => self.app.set_described(true),
                ReaderEvent::AccessibilityDeactivated => self.app.set_described(false),
                ReaderEvent::ActionRequested(request) => {
                    match request.action {
                        accesskit::Action::Click => self.app.press_node(request.target_node.0),
                        accesskit::Action::Focus => self.app.focus_node(request.target_node.0),
                        _ => {}
                    }
                }
            },
            Message::Spoken(id, how) => self.app.spoken(id, how),
            Message::Notice(words) => self.app.notice(words),
            Message::Answered => self.is_asking = false,
        }
        let mut had_requests = false;
        for request in std::mem::take(&mut self.app.requests) {
            had_requests = true;
            self.answer(request, events);
        }
        if changed || had_requests {
            self.redraw();
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if let Some(shown) = &mut self.shown {
            shown.readers.process_event(&shown.window, &event);
        }
        let scale = self.shown.as_ref().map_or(1.0, |s| s.window.scale_factor());
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(err) = self.draw() {
                    self.failure = Some(err);
                    events.exit();
                }
                self.update_cursor();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.redraw(),
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let at = position.to_logical::<f32>(scale);
                self.input(Input::Move(at.x, at.y), events);
                self.update_cursor();
            }
            WindowEvent::CursorLeft { .. } => self.input(Input::Leave, events),
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                let is_down = state == ElementState::Pressed;
                self.input(if is_down { Input::Press } else { Input::Release }, events);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Back,
                ..
            } => self.input(Input::NavigateBack, events),
            WindowEvent::MouseWheel { delta, .. } => {
                let (mut dx, mut dy, is_smooth) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * 120.0, y * 120.0, false),
                    MouseScrollDelta::PixelDelta(p) => {
                        let p = p.to_logical::<f32>(scale);
                        (p.x, p.y, true)
                    }
                };
                if self.modifiers.shift_key() && dx == 0.0 {
                    std::mem::swap(&mut dx, &mut dy);
                }
                self.input(Input::Wheel { dx, dy, is_smooth }, events);
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let held = self.modifiers;
                let is_mac = cfg!(target_os = "macos");
                // AltGr is Control and Alt together on Windows, and types letters.
                let is_command =
                    if is_mac { held.super_key() } else { held.control_key() && !held.alt_key() };
                let is_typed = !is_command
                    && !held.super_key()
                    && (is_mac && !held.control_key() || held.control_key() == held.alt_key());
                match &event.logical_key {
                    // With another key it often changes the keyboard.
                    WinitKey::Named(NamedKey::Space) => {
                        if is_typed {
                            self.input(Input::Text(" ".into()), events);
                        }
                    }
                    WinitKey::Named(NamedKey::Backspace)
                        if held.control_key() || (is_mac && held.alt_key()) =>
                    {
                        self.input(Input::Key(Key::WordBackspace), events);
                    }
                    WinitKey::Named(name) => {
                        if let Some(key) = named_key(name, self.modifiers.shift_key()) {
                            self.input(Input::Key(key), events);
                        }
                    }
                    WinitKey::Character(text) if is_command => {
                        if let Some(c) = text.chars().next() {
                            self.input(Input::Key(Key::Command(c.to_ascii_lowercase())), events);
                        }
                    }
                    WinitKey::Character(_) if is_typed => {
                        if let Some(text) = event.text {
                            self.input(Input::Text(text.to_string()), events);
                        }
                    }
                    _ => {}
                }
            }
            // Kannada and other scripts are often typed with the help of an input method.
            WindowEvent::Ime(Ime::Preedit(text, _)) => self.input(Input::Compose(text), events),
            WindowEvent::Ime(Ime::Commit(text)) => self.input(Input::Text(text), events),
            WindowEvent::DroppedFile(path) => self.input(Input::Drop(path), events),
            _ => {}
        }
    }

    /// Also when Quit is chosen from the menu on a Mac, after which `run` never returns.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.app.finish();
        self.voice = Voice::default();
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        events.set_control_flow(match self.app.wake_at() {
            // Never in the past, which would keep the app awake.
            Some(at) => ControlFlow::WaitUntil(at.max(Instant::now())),
            None => ControlFlow::Wait,
        });
    }
}

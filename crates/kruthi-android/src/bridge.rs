//! The calls from `Native.java`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use jni::errors::{Error, ThrowRuntimeExAndDefault};
use jni::objects::{JClass, JFloatArray, JObject, JString};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::{jni_sig, jni_str, Env, EnvUnowned, JavaVM};
use kruthi_app::app::{App, Request, Spoken};
use kruthi_app::library::Folders;
use kruthi_app::app::phone::{Insets, Touch};
use ndk::hardware_buffer_format::HardwareBufferFormat;
use ndk::native_window::NativeWindow;
use serde_json::json;
use vello_cpu::Pixmap;

struct Phone {
    app: App,
    frame: Pixmap,
    /// Copies of chosen files, which are deleted once the library has its own.
    incoming: Vec<PathBuf>,
    /// What was last told to the Java side.
    told: String,
    /// What screen readers were last told.
    described: String,
    /// It has opened with a book, or with files that were sent to it.
    has_started: bool,
}

/// Run `work` on the app behind `handle`. A panic becomes a Java exception.
fn with<'a, T: Default>(
    mut env: EnvUnowned<'a>,
    handle: jlong,
    work: impl FnOnce(&mut Env<'a>, &mut Phone) -> Result<T, Error>,
) -> T {
    let outcome = env.with_env(|env| -> Result<T, Error> {
        // SAFETY: Java only has the handle from `open`, never frees it, and uses it from one
        // thread, so this is the only reference.
        let phone = unsafe { &mut *(handle as *mut Phone) };
        work(env, phone)
    });
    outcome.resolve::<ThrowRuntimeExAndDefault>()
}

/// Why the library could not be opened, for the person.
#[derive(Debug)]
struct Failure(String);

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}

impl From<Error> for Failure {
    fn from(err: Error) -> Self {
        Self(err.to_string())
    }
}

/// Tell the Java side, from a worker thread, that some work has finished.
fn wake(vm: &JavaVM, class: &jni::refs::Global<JClass<'static>>) {
    // Fails only while the app is going away, when there is nobody left to tell.
    let _ = vm.attach_current_thread(|env| {
        env.call_static_method(class, jni_str!("wake"), jni_sig!("()V"), &[])?;
        Ok::<(), Error>(())
    });
}

#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_open<'a>(
    mut env: EnvUnowned<'a>,
    class: JClass<'a>,
    root: JString<'a>,
) -> jlong {
    let outcome = env.with_env(|env| -> Result<jlong, Failure> {
        let vm = env.get_java_vm()?;
        let class = env.new_global_ref(class)?;
        let folders = Folders::new(PathBuf::from(root.to_string()))
            .map_err(|err| Failure(err.to_string()))?;
        let folder = folders.root().to_path_buf();
        let mut app = App::new(folders, Arc::new(move || wake(&vm, &class)))
            .map_err(|err| Failure(kruthi_app::why_not_open(&err, &folder)))?;
        app.can_drop = false;
        app.has_folders = false;
        let phone = Phone {
            app,
            frame: Pixmap::new(1, 1),
            incoming: Vec::new(),
            told: String::new(),
            described: String::new(),
            has_started: false,
        };
        Ok(Box::into_raw(Box::new(phone)) as jlong)
    });
    outcome.resolve::<ThrowRuntimeExAndDefault>()
}

/// Draw a frame. Returns whether another should follow at once.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_draw<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    surface: JObject<'a>,
    scale: jfloat,
    insets: JFloatArray<'a>,
) -> jboolean {
    with(env, handle, |env, phone| {
        let mut sides = [0.0; 3];
        insets.get_region(env, 0, &mut sides)?;
        let [top, bottom, keyboard] = sides.map(|px| px / scale);
        phone.app.set_insets(Insets { top, bottom, keyboard });
        // SAFETY: both come from the Java call that is being answered.
        let window = unsafe { NativeWindow::from_surface(env.get_raw().cast(), surface.as_raw().cast()) };
        let Some(window) = window else { return Ok(false) };
        let (Ok(width), Ok(height)) =
            (u16::try_from(window.width()), u16::try_from(window.height()))
        else {
            return Ok(false);
        };
        if width == 0 || height == 0 {
            return Ok(false);
        }
        if (phone.frame.width(), phone.frame.height()) != (width, height) {
            phone.frame = Pixmap::new(width, height);
        }
        let again = phone.app.draw(&mut phone.frame, scale);
        // A surface that is going away cannot be drawn on, and is replaced by another.
        let _ = window.set_buffers_geometry(0, 0, Some(HardwareBufferFormat::R8G8B8X8_UNORM));
        if let Ok(mut buffer) = window.lock(None) {
            let row_bytes = usize::from(width) * 4;
            if let Some(lines) = buffer.lines() {
                for (to, from) in lines.zip(phone.frame.data_as_u8_slice().chunks_exact(row_bytes)) {
                    let len = to.len().min(row_bytes);
                    // SAFETY: `from` and `to` do not overlap and both hold at least `len` bytes.
                    // The framebuffer is filled with an opaque page colour, so alpha is 255 and
                    // matches `R8G8B8X8_UNORM`.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            from.as_ptr(),
                            to.as_mut_ptr().cast::<u8>(),
                            len,
                        );
                    }
                }
            }
        }
        Ok(again)
    })
}

/// `kind` is one of the constants of `Native.java`.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_touch<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    kind: jint,
    x: jfloat,
    y: jfloat,
    seconds: jfloat,
) {
    with(env, handle, |_, phone| {
        let touch = match kind {
            0 => Touch::Down,
            1 => Touch::Move,
            2 => Touch::Up,
            _ => Touch::Cancel,
        };
        phone.app.touch(touch, x, y, seconds);
        Ok(())
    });
}

/// A screen reader listens, or has stopped.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_setDescribed<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    is_described: jboolean,
) {
    with(env, handle, |_, phone| {
        phone.app.set_described(is_described);
        phone.described.clear();
        Ok(())
    });
}

/// What is on the screen, in pixels, or null if nothing has changed.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_describe<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    scale: jfloat,
) -> JString<'a> {
    with(env, handle, |env, phone| {
        if !phone.app.is_described() {
            return Ok(JString::null());
        }
        let nodes = phone.app.describe().nodes.into_iter().map(|node| {
            let r = node.area;
            let area = [r.x, r.y, r.x + r.w, r.y + r.h].map(|v| (v * scale).round() as i32);
            json!({
                "id": node.id.to_string(),
                "kind": format!("{:?}", node.kind),
                "name": node.name,
                "value": node.value,
                "area": area,
                "isOn": node.is_on,
                "isNews": node.is_news,
            })
        });
        let all = serde_json::Value::Array(nodes.collect()).to_string();
        if all == phone.described {
            return Ok(JString::null());
        }
        phone.described.clone_from(&all);
        JString::from_str(env, all)
    })
}

#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_pressNode<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    id: JString<'a>,
) {
    with(env, handle, |_, phone| {
        if let Ok(id) = id.to_string().parse() {
            phone.app.press_node(id);
        }
        Ok(())
    });
}

/// A sentence was read aloud, or was not. `how` is one of the constants of `Native.java`.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_spoken<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    id: jint,
    how: jint,
) {
    with(env, handle, |_, phone| {
        let how = match how {
            0 => Spoken::Done,
            1 => Spoken::NoVoice,
            2 => Spoken::Failed,
            _ => Spoken::Stopped,
        };
        // It is a number from here, which Java has no unsigned type for.
        phone.app.spoken(id as u32, how);
        Ok(())
    });
}

/// The person went back. Returns whether there was somewhere to go in the app.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_back<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
) -> jboolean {
    with(env, handle, |_, phone| Ok(phone.app.back()))
}

/// The text of the field that is being typed in, and the caret in UTF-16 units.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_type<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    text: JString<'a>,
    caret: jint,
) {
    with(env, handle, |_, phone| {
        phone.app.set_typed(&text.to_string(), usize::try_from(caret).unwrap_or(0));
        Ok(())
    });
}

/// The keyboard's own button for being done.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_enter<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
) {
    with(env, handle, |_, phone| {
        phone.app.finish_typing();
        Ok(())
    });
}

/// Add books from files, one path on each line.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_add<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    files: JString<'a>,
) {
    with(env, handle, |_, phone| {
        let files: Vec<_> = files.to_string().lines().map(PathBuf::from).collect();
        phone.has_started = true;
        phone.incoming.extend_from_slice(&files);
        phone.app.receive(files);
        Ok(())
    });
}

/// Add a dictionary file that was chosen for looking up words.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_dictionary<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    file: JString<'a>,
) {
    with(env, handle, |_, phone| {
        let file = PathBuf::from(file.to_string());
        phone.incoming.push(file.clone());
        phone.app.add_dictionary(file);
        Ok(())
    });
}

/// Use a picture as the cover of a book.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_cover<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
    book_id: JString<'a>,
    file: JString<'a>,
) {
    with(env, handle, |_, phone| {
        // It is read in the background. The copy is deleted when the app is next started.
        phone.app.choose_cover(&book_id.to_string(), Path::new(&file.to_string()));
        Ok(())
    });
}

/// Open the book that was read last, when the app has just been opened.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_resume<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
) {
    with(env, handle, |_, phone| {
        if !std::mem::replace(&mut phone.has_started, true) {
            phone.app.resume();
        }
        Ok(())
    });
}

/// Save everything, as the app may be stopped at any time while it is not on screen.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_pause<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
) {
    with(env, handle, |_, phone| {
        phone.app.finish();
        Ok(())
    });
}

/// Take in finished work. Returns the milliseconds until this should be called again, or -1.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_tick<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
) -> jint {
    with(env, handle, |_, phone| {
        let has_changed = phone.app.tick();
        if !phone.app.is_importing() {
            for file in phone.incoming.drain(..) {
                let _ = std::fs::remove_file(&file);
                // Each came in a folder of its own.
                let _ = file.parent().map(std::fs::remove_dir);
            }
        }
        if has_changed {
            return Ok(0); // The next call comes after the app was drawn again.
        }
        let wait = phone.app.wake_at().map(|at| at.saturating_duration_since(Instant::now()));
        Ok(wait.map_or(-1, |w| jint::try_from(w.as_millis() + 1).unwrap_or(jint::MAX)))
    })
}

/// What the screen should look like and what the app asks for, as JSON, or null if nothing
/// has changed since the last call.
#[no_mangle]
extern "system" fn Java_io_github_bebhuvan_kruthi_Native_news<'a>(
    env: EnvUnowned<'a>,
    _: JClass<'a>,
    handle: jlong,
) -> JString<'a> {
    with(env, handle, |env, phone| {
        let app = &mut phone.app;
        let asked = std::mem::take(&mut app.requests);
        let requests: Vec<_> = asked
            .into_iter()
            .filter_map(|request| match request {
                Request::PickFiles | Request::PickFolder => Some(json!({"kind": "files"})),
                Request::PickDictionary => Some(json!({"kind": "dictionary"})),
                Request::PickPicture(id) => Some(json!({"kind": "picture", "book": id})),
                Request::OpenAddress(address) => {
                    Some(json!({"kind": "address", "address": address}))
                }
                Request::Say(speech) => Some(json!({
                    "kind": "say",
                    "id": speech.id,
                    "text": speech.text,
                    "language": speech.language,
                    "pace": speech.pace,
                })),
                Request::Hush => Some(json!({"kind": "hush"})),
                Request::Copy(text) => Some(json!({"kind": "copy", "text": text})),
                Request::SaveText { name, text } => {
                    Some(json!({"kind": "save", "name": name, "text": text}))
                }
                // The system's own keyboard pastes.
                Request::Paste => None,
                Request::OpenFolder(_) | Request::ToggleFullScreen | Request::Quit => None,
            })
            .chain(app.take_caught_word().then(|| json!({"kind": "caught"})))
            .chain(app.take_caret().map(|at| json!({"kind": "caret", "at": at})))
            .collect();
        let has_requests = !requests.is_empty();
        let news = json!({
            "canGoBack": app.can_go_back(),
            "isDark": app.is_dark(),
            "isReading": app.is_reading(),
            "isBookOpen": app.is_book_open(),
            "isAloud": app.is_reading_aloud(),
            "field": app.typing().map(|(name, _)| name),
            "requests": requests,
        });
        let text = news.to_string();
        if text == phone.told && !has_requests {
            return Ok(JString::null());
        }
        phone.told.clone_from(&text);
        // The text goes along with the news, but typing is not news.
        let mut news = news;
        news["text"] = json!(app.typing().map(|(_, text)| text.to_string()));
        JString::from_str(env, news.to_string())
    })
}

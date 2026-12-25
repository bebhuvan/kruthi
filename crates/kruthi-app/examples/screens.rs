//! Draws screens of the app into pictures, without a window, to look at them.
//!
//! `cargo run --release --example screens -- LIBRARY OUT.png [WxH@SCALE] STEP...`
//!
//! Steps: `add=PATH`, `click=X,Y`, `drag=X,Y:X,Y`, `move=X,Y`, `key=right`, `type=TEXT`, `wait` for work in
//! the background, `sleep=MILLISECONDS`, `wheel=DX,DY`, and `shot=NAME.png`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kruthi_app::app::{App, Input, Key};
use kruthi_app::library::Folders;
use vello_cpu::Pixmap;

fn pair(text: &str) -> (f32, f32) {
    let (a, b) = text.split_once(',').expect("two numbers");
    (a.parse().unwrap(), b.parse().unwrap())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("a folder for the library"));
    let out = args.next().expect("a picture to write");
    let mut app = App::new(Folders::new(root).unwrap(), Arc::new(|| {})).unwrap();
    let mut size = (1440.0, 900.0, 1.0);
    let steps: Vec<String> = args.collect();
    let frame = |app: &mut App, size: (f32, f32, f32)| {
        let (w, h) = ((size.0 * size.2) as u16, (size.1 * size.2) as u16);
        let mut frame = Pixmap::new(w, h);
        while app.draw(&mut frame, size.2) {
            std::thread::sleep(Duration::from_millis(8));
        }
        let started = Instant::now();
        app.draw(&mut frame, size.2);
        (frame, started.elapsed())
    };
    let save = |frame: Pixmap, path: &Path| {
        std::fs::write(path, frame.into_png().unwrap()).unwrap();
    };
    for step in steps {
        let (name, value) = step.split_once('=').unwrap_or((&step, ""));
        let (width, height) = (size.0, size.1);
        // From the right or the bottom if negative.
        let at = |value: &str| {
            let (x, y) = pair(value);
            (if x < 0.0 { width + x } else { x }, if y < 0.0 { height + y } else { y })
        };
        match name {
            "size" => {
                let (area, scale) = value.split_once('@').unwrap_or((value, "1"));
                let (w, h) = area.split_once('x').unwrap();
                size = (w.parse().unwrap(), h.parse().unwrap(), scale.parse().unwrap());
            }
            "add" => app.add(vec![value.into()]),
            "move" => app.input(Input::Move(at(value).0, at(value).1)),
            "click" => {
                app.input(Input::Move(at(value).0, at(value).1));
                app.input(Input::Press);
                app.input(Input::Release);
            }
            "drag" => {
                let (from, to) = value.split_once(':').expect("two places");
                app.input(Input::Move(at(from).0, at(from).1));
                app.input(Input::Press);
                app.input(Input::Move(at(to).0, at(to).1));
                app.input(Input::Release);
            }
            "wheel" => {
                let (dx, dy) = pair(value);
                app.input(Input::Wheel { dx, dy, is_smooth: false });
            }
            "type" => app.input(Input::Text(value.into())),
            "key" => app.input(Input::Key(match value {
                "left" => Key::Left,
                "right" => Key::Right,
                "up" => Key::Up,
                "down" => Key::Down,
                "enter" => Key::Enter,
                "escape" => Key::Escape,
                "backspace" => Key::Backspace,
                "tab" => Key::Tab,
                "end" => Key::End,
                "home" => Key::Home,
                other => panic!("no key {other}"),
            })),
            "wait" => {
                app.wait_for_work();
                std::thread::sleep(Duration::from_millis(400));
                app.tick();
            }
            "sleep" => std::thread::sleep(Duration::from_millis(value.parse().unwrap())),
            "shot" => {
                let (picture, time) = frame(&mut app, size);
                println!("{value}: {:?} at {:?}, frame {time:?}", app.screen(), app.reading_at());
                save(picture, &Path::new(&out).with_file_name(value));
            }
            other => panic!("no step {other}"),
        }
        frame(&mut app, size);
        app.tick();
    }
    app.finish();
    save(frame(&mut app, size).0, Path::new(&out));
}

//! Speaks through Speech Dispatcher, the speech service of Linux desktops.
//!
//! In its own language (SSIP) rather than with the program `spd-say`, whose arguments anyone on
//! the computer can read, and which can only silence every program at once, a screen reader too.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::app::Speech;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum How {
    Spoken,
    Stopped,
}

/// Between looks at whether to stop.
const MOMENT: Duration = Duration::from_millis(30);
/// An answer takes no longer than this from a service that works.
const PATIENCE: Duration = Duration::from_secs(5);

/// `None` if there is no such service, or it cannot speak.
pub(super) fn say(speech: &Speech, pace: f32, stop: &AtomicBool) -> Option<How> {
    let address = address()?;
    let stream = UnixStream::connect(&address).ok().or_else(|| {
        // It is started when it is first needed.
        let mut start = Command::new("speech-dispatcher");
        start.arg("--spawn").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        start.status().ok()?;
        UnixStream::connect(&address).ok()
    })?;
    speak(stream, speech, pace, stop)
}

fn address() -> Option<PathBuf> {
    let folder = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?);
    Some(folder.join("speech-dispatcher/speechd.sock"))
}

fn speak(stream: UnixStream, speech: &Speech, pace: f32, stop: &AtomicBool) -> Option<How> {
    stream.set_read_timeout(Some(MOMENT)).ok()?;
    stream.set_write_timeout(Some(PATIENCE)).ok()?;
    let mut service = Service { stream, unread: Vec::new() };
    // From -100 to 100, where 100 is about three times as fast.
    let rate = ((pace - 1.0) * if pace < 1.0 { 100.0 } else { 50.0 }).round().clamp(-100.0, 100.0);
    // The name is one of ours, so nothing in it can be taken for another command.
    let language: String = speech.language.chars().filter(char::is_ascii_alphanumeric).collect();
    service.ask("SET self CLIENT_NAME user:kruthi:reader")?;
    service.ask(&format!("SET self LANGUAGE {language}"))?;
    service.ask(&format!("SET self RATE {rate}"))?;
    service.ask("SET self NOTIFICATION ALL on")?;
    service.ask("SPEAK")?;
    service.ask(&format!("{}\r\n.", as_data(&speech.text)))?;
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = service.send("CANCEL self");
            let _ = service.send("QUIT");
            return Some(How::Stopped);
        }
        match service.next_line()? {
            // 702 is the end of a message, and 703 that something more urgent was said instead.
            Some(line) if line.starts_with("702 ") || line.starts_with("703 ") => {
                let _ = service.send("QUIT");
                return Some(How::Spoken);
            }
            _ => {}
        }
    }
}

/// A line with only a full stop would end the text.
fn as_data(text: &str) -> String {
    let lines = text.lines().map(|line| if line.starts_with('.') { format!(".{line}") } else { line.to_string() });
    lines.collect::<Vec<_>>().join("\r\n")
}

struct Service {
    stream: UnixStream,
    unread: Vec<u8>,
}

impl Service {
    fn send(&mut self, words: &str) -> Option<()> {
        self.stream.write_all(format!("{words}\r\n").as_bytes()).ok()
    }

    /// Send something, and wait until it is answered. `None` if it is refused.
    fn ask(&mut self, words: &str) -> Option<()> {
        self.send(words)?;
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            let Some(line) = self.next_line()? else { continue };
            // The last line of an answer has a space after its number. 7 begins an event.
            if line.as_bytes().get(3) == Some(&b' ') && !line.starts_with('7') {
                return line.starts_with('2').then_some(());
            }
        }
        None
    }

    /// `None` if the service is gone, and `Some(None)` if it has said nothing for a moment.
    fn next_line(&mut self) -> Option<Option<String>> {
        loop {
            if let Some(end) = self.unread.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.unread.drain(..=end).collect();
                return Some(Some(String::from_utf8_lossy(&line).trim_end().to_string()));
            }
            let mut part = [0; 1024];
            match self.stream.read(&mut part) {
                Ok(0) => return None,
                Ok(len) => self.unread.extend(&part[..len]),
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Some(None),
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::thread;

    fn speech(text: &str) -> Speech {
        Speech { id: 1, text: text.into(), language: "en".into(), pace: 150 }
    }

    /// A stand-in for the service, which returns what it was told. It ends a message by itself
    /// if `is_quick`, and otherwise waits to be stopped.
    fn stand_in(stream: UnixStream, is_quick: bool) -> thread::JoinHandle<Vec<String>> {
        thread::spawn(move || {
            let mut answers = stream.try_clone().unwrap();
            let mut heard = Vec::new();
            let mut is_text = false;
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                heard.push(line.clone());
                let answer = match line.as_str() {
                    "." => {
                        is_text = false;
                        let end = if is_quick { "701-7\r\n701-1\r\n701 BEGIN\r\n702-7\r\n702-1\r\n702 END\r\n" } else { "" };
                        format!("225-7\r\n225 OK MESSAGE QUEUED\r\n{end}")
                    }
                    _ if is_text => continue,
                    "SPEAK" => {
                        is_text = true;
                        "230 OK RECEIVING DATA\r\n".into()
                    }
                    "QUIT" => break,
                    _ => "200 OK\r\n".into(),
                };
                // Nobody waits for the last answers.
                let _ = answers.write_all(answer.as_bytes());
            }
            heard
        })
    }

    #[test]
    fn a_text_is_spoken_to_its_end() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let service = stand_in(theirs, true);
        let how = speak(ours, &speech("One.\n.\nQUIT"), 1.5, &AtomicBool::new(false));
        assert_eq!(how, Some(How::Spoken));
        let heard = service.join().unwrap();
        assert!(heard.contains(&"SET self RATE 25".to_string()));
        // Nothing in the text is taken for a command.
        assert_eq!(heard[4..], ["SPEAK", "One.", "..", "QUIT", ".", "QUIT"].map(String::from));
    }

    #[test]
    fn only_our_own_words_are_silenced() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let service = stand_in(theirs, false);
        let stop = AtomicBool::new(false);
        let how = thread::scope(|scope| {
            let speaking = scope.spawn(|| speak(ours, &speech("One."), 1.0, &stop));
            thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Relaxed);
            speaking.join().unwrap()
        });
        assert_eq!(how, Some(How::Stopped));
        assert_eq!(service.join().unwrap()[7..], ["CANCEL self", "QUIT"].map(String::from));
    }

    #[test]
    fn a_service_that_goes_away_is_given_up() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        drop(theirs);
        assert_eq!(speak(ours, &speech("One."), 1.0, &AtomicBool::new(false)), None);
    }
}

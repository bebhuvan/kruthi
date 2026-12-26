//! Speaks with the voices of the system, through the program that each system has for it.
//!
//! The text of a book never becomes part of a command: it is given to the program as its input,
//! or as one argument that cannot be taken for an option.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::app::{Speech, Spoken};

/// Words a minute at the usual pace.
const WORDS: f32 = 175.0;

#[derive(Default)]
pub struct Voice {
    /// Set to stop what is being said, and the thread that waits for it.
    now: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
}

/// A program to try, and whether it reads the text from its input.
struct Speaker {
    command: Command,
    reads_input: bool,
}

impl Voice {
    /// Speak on another thread, and tell `done` how it ended, unless it was stopped.
    pub fn say(&mut self, speech: Speech, done: impl FnOnce(u32, Spoken) + Send + 'static) {
        let before = self.now.take();
        if let Some((stop, _)) = &before {
            stop.store(true, Ordering::Relaxed);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let is_stopped = Arc::clone(&stop);
        let waiting = std::thread::spawn(move || {
            // Silencing the one before would also silence this one.
            if let Some((_, before)) = before {
                let _ = before.join();
            }
            if is_stopped.load(Ordering::Relaxed) {
                return;
            }
            for speaker in speakers(&speech) {
                let is_spoken = run(speaker, &speech.text, &is_stopped);
                if is_stopped.load(Ordering::Relaxed) {
                    return;
                }
                if is_spoken {
                    return done(speech.id, Spoken::Done);
                }
            }
            done(speech.id, Spoken::NoVoice);
        });
        self.now = Some((stop, waiting));
    }

    pub fn hush(&mut self) {
        if let Some((stop, _)) = self.now.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for Voice {
    /// Returns once it is quiet, as the voice would go on after the app has ended.
    fn drop(&mut self) {
        if let Some((stop, waiting)) = self.now.take() {
            stop.store(true, Ordering::Relaxed);
            let _ = waiting.join();
        }
    }
}

/// 1 is the usual one.
fn pace(speech: &Speech) -> f32 {
    f32::from(speech.pace) / 100.0
}

/// Returns whether the program is there and could speak.
fn run(speaker: Speaker, text: &str, stop: &AtomicBool) -> bool {
    let Speaker { mut command, reads_input } = speaker;
    // Speech Dispatcher speaks for its program, and goes on without it.
    let is_spoken_by_another = cfg!(target_os = "linux") && !reads_input;
    command.stdin(if reads_input { Stdio::piped() } else { Stdio::null() });
    command.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(mut child) = command.spawn() else { return false };
    if let Some(mut input) = child.stdin.take() {
        // A program that ends early has no more need of it, and says so when it is waited for.
        let _ = input.write_all(text.as_bytes());
    }
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if stop.load(Ordering::Relaxed) => {
                end(&mut child, is_spoken_by_another);
                return true;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(_) => return false,
        }
    }
}

fn end(child: &mut Child, is_spoken_by_another: bool) {
    let _ = child.kill();
    let _ = child.wait();
    if is_spoken_by_another {
        if let Ok(mut cancel) = Command::new("spd-say").arg("-C").stderr(Stdio::null()).spawn() {
            let _ = cancel.wait();
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn speakers(speech: &Speech) -> Vec<Speaker> {
    // From -100 to 100, where 100 is about three times as fast.
    let rate = ((pace(speech) - 1.0) * if speech.pace < 100 { 100.0 } else { 50.0 }).round();
    let mut dispatcher = Command::new("spd-say");
    dispatcher.args(["-w", "-l", &speech.language, "-r", &rate.to_string(), "--", &speech.text]);
    let speed = (WORDS * pace(speech)).round().to_string();
    let mut espeak = Command::new("espeak-ng");
    espeak.args(["-v", &speech.language, "-s", &speed, "--stdin"]);
    vec![
        Speaker { command: dispatcher, reads_input: false },
        Speaker { command: espeak, reads_input: true },
    ]
}

#[cfg(target_os = "macos")]
fn speakers(speech: &Speech) -> Vec<Speaker> {
    let speed = (WORDS * pace(speech)).round().to_string();
    let mut command = Command::new("say");
    command.args(["-r", &speed, "-f", "-"]);
    // The usual voice speaks the language of the Mac. For another one, one of its voices.
    if speech.language != "en" {
        let list = Command::new("say").args(["-v", "?"]).output().map(|o| o.stdout).unwrap_or_default();
        let Some(voice) = voice_for(&String::from_utf8_lossy(&list), &speech.language) else {
            return Vec::new();
        };
        command.args(["-v", &voice]);
    }
    vec![Speaker { command, reads_input: true }]
}

/// The first voice for a language in the list of a Mac, where each line is a name, the language
/// and an example: `Soumya              kn_IN    # ನಮಸ್ಕಾರ`.
#[cfg(any(target_os = "macos", test))]
fn voice_for(list: &str, language: &str) -> Option<String> {
    list.lines().find_map(|line| {
        let (name, code) = line.split('#').next()?.trim().rsplit_once(char::is_whitespace)?;
        (code.split(['_', '-']).next() == Some(language)).then(|| name.trim().to_string())
    })
}

#[cfg(windows)]
fn speakers(speech: &Speech) -> Vec<Speaker> {
    // What differs is given in the environment, so that the script is always the same.
    const SCRIPT: &str = "\
        $ErrorActionPreference = 'Stop'; \
        [Console]::InputEncoding = New-Object Text.UTF8Encoding $false; \
        Add-Type -AssemblyName System.Speech; \
        $speaker = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
        $voice = $speaker.GetInstalledVoices() | Where-Object { $_.Enabled -and \
            $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq $env:KRUTHI_LANGUAGE } | Select-Object -First 1; \
        if (-not $voice) { exit 3 }; \
        $speaker.SelectVoice($voice.VoiceInfo.Name); \
        $speaker.Rate = [int]$env:KRUTHI_RATE; \
        $speaker.Speak([Console]::In.ReadToEnd())";
    // From -10 to 10, where 10 is three times as fast.
    let rate = (pace(speech).ln() / 3.0_f32.ln() * 10.0).round();
    // By its full path, so that no other program of that name is started.
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let program = std::path::Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(program);
    command.args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT]);
    command.env("KRUTHI_LANGUAGE", &speech.language).env("KRUTHI_RATE", rate.to_string());
    vec![Speaker { command, reads_input: true }]
}

#[cfg(test)]
mod tests {
    use super::voice_for;

    #[test]
    fn a_voice_is_found_in_the_list_of_a_mac() {
        let list = "Alex                en_US    # Most people recognize me.\n\
                    Eddy (German (Germany)) de_DE # Hallo! Ich heiße Eddy.\n\
                    Soumya              kn_IN    # ನಮಸ್ಕಾರ\n";
        assert_eq!(voice_for(list, "kn").as_deref(), Some("Soumya"));
        assert_eq!(voice_for(list, "de").as_deref(), Some("Eddy (German (Germany))"));
        assert_eq!(voice_for(list, "ta"), None);
    }
}

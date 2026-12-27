#!/usr/bin/env python3
"""Use the app on a running emulator as a person would, and keep pictures of every step.

    try_on_emulator.py KRUTHI.apk FOLDER_WITH_SAMPLE_BOOKS FOLDER_FOR_PICTURES

Places are in the app's own units (dp), as in crates/kruthi-app/src/library_screens/phone.rs.
"""

import re
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

PACKAGE = "io.github.bebhuvan.kruthi.beta"
ACTIVITY = f"{PACKAGE}/io.github.bebhuvan.kruthi.MainActivity"


def adb(*args, check=True, binary=False):
    done = subprocess.run(["adb", *args], capture_output=True, timeout=120)
    if check and done.returncode != 0:
        raise SystemExit(f"adb {' '.join(args)}: {done.stderr.decode()}{done.stdout.decode()}")
    return done.stdout if binary else done.stdout.decode(errors="replace")


class Phone:
    def __init__(self, pictures):
        self.pictures = pictures
        self.count = 0
        self.density = int(re.findall(r"(\d+)", adb("shell", "wm", "density"))[-1]) / 160
        width, height = re.findall(r"(\d+)x(\d+)", adb("shell", "wm", "size"))[-1]
        self.width, self.height = int(width) / self.density, int(height) / self.density
        insets = adb("shell", "dumpsys", "window")
        found = re.search(r"type=statusBars[^\n]*?frame=\[0,0\]\[\d+,(\d+)\]", insets)
        self.status = int(found.group(1)) / self.density if found else 24
        print(f"{self.width:.0f} by {self.height:.0f}, status bar {self.status:.0f}")

    def down(self, y):
        """A height in the design, whose top 46 belong to the system."""
        return y - 46 + self.status

    def tap(self, x, y):
        x = self.width + x if x < 0 else x
        y = self.height + y if y < 0 else y
        adb("shell", "input", "tap", str(int(x * self.density)), str(int(y * self.density)))
        time.sleep(1.5)

    def swipe(self, x1, y1, x2, y2, milliseconds=200):
        places = [str(int(v * self.density)) for v in (x1, y1, x2, y2)]
        adb("shell", "input", "swipe", *places, str(milliseconds))
        time.sleep(1.5)

    def back(self):
        adb("shell", "input", "keyevent", "KEYCODE_BACK")
        time.sleep(1.5)

    def picture(self, name):
        self.count += 1
        data = adb("exec-out", "screencap", "-p", binary=True)
        (self.pictures / f"{self.count:02}-{name}.png").write_bytes(data)
        print(f"{name}: {len(data) // 1024} KB", flush=True)
        if not adb("shell", "pidof", PACKAGE, check=False).strip():
            print(adb("logcat", "-d", "-t", "600", "ActivityManager:I", "lmkd:I", "Zygote:I", "*:W"))
            raise SystemExit(f"Kruthi is no longer running at: {name}")

    def find(self, text, seconds=30):
        """The middle of something in another app, in pixels."""
        end = time.time() + seconds
        while time.time() < end:
            # Without the one before, which would be read again if this fails.
            adb("shell", "rm", "-f", "/sdcard/screen.xml")
            adb("shell", "uiautomator", "dump", "/sdcard/screen.xml", check=False)
            screen = adb("shell", "cat", "/sdcard/screen.xml", check=False)
            try:
                nodes = list(ET.fromstring(screen).iter("node"))
            except ET.ParseError:
                continue
            # The file picker has a button for a preview, whose name holds that of the file.
            nodes.sort(key=lambda node: (node.get("text") or "").lower() != text.lower())
            for node in nodes:
                # Some versions of Android write their buttons in capitals.
                words = f"{node.get('text')}\n{node.get('content-desc')}".lower()
                if text.lower() in words:
                    x1, y1, x2, y2 = map(int, re.findall(r"\d+", node.get("bounds")))
                    return (x1 + x2) // 2, (y1 + y2) // 2
            time.sleep(1)
        return None

    def press(self, text, hold=False):
        place = self.find(text)
        if place is None:
            self.picture("not-found")
            raise SystemExit(f"“{text}” is not on the screen")
        x, y = map(str, place)
        adb("shell", "input", "swipe", x, y, x, y, "900" if hold else "60")
        time.sleep(1.5)

    def start(self):
        adb("shell", "am", "start", "-W", "-n", ACTIVITY)
        time.sleep(3)


def open_downloads(phone):
    """The picker starts with the recent files, where new ones can be missing for a while. Its list of
    places slides in, and a press while it still moves can miss, so this looks where it ended up."""
    for _ in range(4):
        phone.press("Show roots")
        phone.press("Downloads")
        if phone.find("Files in Downloads", 8) is not None:
            return
    phone.picture("not-found")
    raise SystemExit("the file picker does not open Downloads")


def choose_together(phone, names):
    """Choose several files in Downloads, and say whether it worked. Android can read the list again
    long after new files came, which forgets what was chosen. The next press then opens one file."""
    open_downloads(phone)
    phone.press(names[0], hold=True)
    for count, name in enumerate(names, 1):
        if count > 1:
            phone.press(name)
        if phone.find(f"{count} selected", 10) is None:
            phone.picture("no-longer-chosen")
            return False
    phone.press("Select")
    time.sleep(4)
    # It is still there if they were forgotten just before.
    return PACKAGE in "".join(re.findall("mCurrentFocus=.*", adb("shell", "dumpsys", "window")))


def add_books(phone, names):
    """Choose all the books in the system's own file picker, from the start if it forgets them."""
    for _ in range(4):
        adb("shell", "pm", "clear", PACKAGE)
        phone.start()
        phone.picture("first-time")
        phone.tap(90, phone.down(583) + 41)
        phone.picture("file-picker")
        if choose_together(phone, names):
            return
    raise SystemExit("the books could not be chosen together")


def save_notes(phone):
    """Save the notes, with the app ended by the system while a place is chosen."""
    phone.tap(-60, phone.down(72))
    if phone.find("Kruthi notes") is None:
        phone.picture("not-found")
        raise SystemExit("nothing asks where to save the notes")
    adb("shell", "am", "kill", PACKAGE)
    print("ended meanwhile:", not adb("shell", "pidof", PACKAGE, check=False).strip())
    phone.press("Save")
    time.sleep(3)
    phone.picture("notes-saved")
    saved = adb("shell", "cat /sdcard/Download/Kruthi*.md", check=False)
    if "Read this again" not in saved:
        raise SystemExit(f"the notes were not saved: {saved!r}")


def read_aloud(phone):
    """Start it and stop it. Whether anything is heard depends on the voices of the emulator."""
    phone.tap(phone.width / 2, 450)
    phone.tap(-45, phone.down(72))
    phone.tap(-60, -51)
    phone.picture("reading-aloud")
    phone.tap(phone.width / 2, 450)
    phone.picture("reading-aloud-with-buttons")


def look_up(phone, book):
    """Add a dictionary of the words of this book with the file picker, and find one in it."""
    with zipfile.ZipFile(book) as parts:
        text = " ".join(parts.read(name).decode() for name in parts.namelist() if name.endswith("html"))
    words = sorted(set(re.findall("[a-z]+", text.lower())))
    with tempfile.TemporaryDirectory() as folder:
        file = Path(folder) / "small.dictionary"
        with zipfile.ZipFile(file, "w") as parts:
            parts.writestr("dictionary.json", '{"format":1,"language":"en","name":"Small","credit":"Nobody"}')
            parts.writestr("words.tsv", "".join(f"{word}\t\tword\tit is in the book\n" for word in words))
            parts.writestr("forms.tsv", "")
        adb("push", str(file), "/sdcard/Download/")
    middle = phone.width / 2
    phone.swipe(middle, 300, middle, 300, 900)
    phone.press("Meaning")
    phone.press("Choose the file")
    open_downloads(phone)
    phone.press("small.dictionary")
    phone.picture("a-dictionary-added")
    if phone.find("it is in the book", 5) is None:
        phone.swipe(middle, 300, middle, 300, 900)
        phone.press("Meaning")
    if phone.find("it is in the book") is None:
        phone.picture("not-found")
        raise SystemExit("the meaning is not shown")
    phone.picture("a-meaning")
    phone.back()


def check_descriptions(phone):
    """What TalkBack reads. The dump of the screen asks for the same. How its presses turn the page
    is tested in crates/kruthi-app/src/tests/phone.rs, as a tap here is not one of its presses."""
    for words in ["Page 1 of", "Next page", "Previous page"]:
        if phone.find(words) is None:
            phone.picture("not-found")
            raise SystemExit(f"a screen reader does not hear “{words}”")
    phone.tap(phone.width - 30, 500)
    if phone.find("Page 2 of") is None:
        raise SystemExit("a screen reader is not told of the new page")


def main():
    apk, books, pictures = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
    pictures.mkdir(parents=True, exist_ok=True)
    adb("logcat", "-c")
    # A new phone explains the full screen once, over the app, and hides the app from `find`.
    adb("shell", "settings", "put", "secure", "immersive_mode_confirmations", "confirmed")
    adb("install", "-r", apk)
    names = sorted(books.glob("*.epub"))
    for book in names:
        adb("push", str(book), "/sdcard/Download/")
    phone = Phone(pictures)
    down = phone.down

    add_books(phone, [book.name for book in names])
    phone.picture("new-books")

    # A new shelf, named with the keyboard.
    phone.tap(166, down(440) + 136 + 6 + 22)
    phone.picture("naming-a-shelf")
    adb("shell", "input", "text", "Winter")
    time.sleep(1)
    phone.picture("named-with-the-keyboard")
    phone.tap(-40, down(72))
    phone.picture("on-the-shelf")

    phone.back()
    phone.picture("shelves")
    phone.tap(100, down(300))
    phone.picture("one-book")
    phone.tap(80, -50)
    phone.picture("reading")
    phone.swipe(330, 500, 60, 500)
    phone.picture("second-page")
    phone.swipe(60, 500, 330, 500)
    check_descriptions(phone)
    look_up(phone, books / "moby-dick.epub")

    # Mark a word by resting on it, and write a note.
    phone.swipe(phone.width / 2, 300, phone.width / 2, 300, 900)
    phone.picture("a-marked-word")
    phone.tap(128, -55)
    adb("shell", "input", "text", "Read%sthis%sagain")
    time.sleep(1)
    phone.picture("writing-a-note")
    adb("shell", "input", "keyevent", "KEYCODE_ENTER")
    time.sleep(1.5)
    phone.picture("a-note-in-the-margin")

    phone.tap(phone.width / 2, 450)
    phone.picture("reading-with-buttons")
    phone.tap(-45, down(72))
    phone.picture("type-and-paper")
    phone.tap(-40, -196)
    phone.back()
    phone.picture("night")

    # Stopped by the system in the middle of a book, it opens again where it was.
    adb("shell", "input", "keyevent", "KEYCODE_HOME")
    time.sleep(2)
    adb("shell", "am", "force-stop", PACKAGE)
    phone.start()
    phone.picture("opened-again")

    phone.tap(phone.width / 2, 450)
    phone.tap(-45, down(72))
    phone.tap(60, -51)
    phone.picture("settings")
    phone.tap(176, 323)
    phone.swipe(200, 800, 200, 300)
    phone.picture("more-settings")
    for _ in range(3):
        phone.back()
    phone.tap(106, down(72))
    phone.picture("all-books")
    phone.tap(100, down(130))
    adb("shell", "input", "text", "moby")
    time.sleep(1.5)
    phone.picture("finding-a-book")
    phone.back()
    phone.back()
    phone.tap(154, down(72))
    phone.picture("all-notes")
    save_notes(phone)
    phone.start()
    read_aloud(phone)

    log = adb("logcat", "-d", "*:E")
    (pictures / "errors.txt").write_text(log)
    if "FATAL EXCEPTION" in log and PACKAGE in log:
        raise SystemExit(log)
    print("Everything was tried.")


if __name__ == "__main__":
    main()

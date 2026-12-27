# Review 0001: the whole of Kruthi, before a public release

Reviewed up to: `07235d700738c908fce3bc4460a7266c3f1a71f3` (branch `feat/reading-help`)
Reviewer model: Claude Opus 5.6, in a session that did not write the code, with four helpers. No repository file was changed.

Gates, run on 2026-12-26:

| Check | Result |
|---|---|
| `cargo test --workspace --no-fail-fast --offline --locked` | 323 passed, 0 failed, 0 ignored |
| `cargo clippy … -D warnings` | clean |
| `cargo deny check advisories` (stored database) | 1 notice: `chrono` is unmaintained, RUSTSEC-2026-0543 |
| gitleaks on 73 commits | no secrets found |
| One `verify` command | does not exist (finding 24) |
| Android build and emulator test for this commit | never run (finding 15) |

## In plain words

Kruthi's library is solid: moving up from older versions, killing the app during an upgrade, and running two copies at once did not damage it. The app is not ready for a public release yet. Some ordinary books show wrongly: long table cells are cut off and pictures are stretched. On a phone, "Stop reading" can fail, and blind readers using TalkBack cannot turn pages reliably. A tiny damaged picture can close the whole app. The promise of never using the internet holds in behaviour, but the desktop app still contains unused network code, and voices on a computer are not checked.

## How to read this

- **Reproduced (app)**: seen in the app's own code, driven by a test without a window.
- **Reproduced (engine)**: seen by calling the library crates directly.
- **Read only**: found by following the code; not run.
- "By a helper" means that the lead reviewer checked the code but did not repeat the run.
- `Resolution` was added with the fixes. The line numbers are those of the reviewed commit.

---

# A. Fix before release

## High

### 1. [high] A table row taller than the page is cut off, and the rest cannot be reached
- Where: `crates/kruthi-layout/src/paginate.rs:1275-1291` makes a row indivisible; `:2292-2298` places it whole on one page.
- Failure: many books put verse, parallel translations or a whole chapter in table cells. The text runs over the page footer and off the bottom, and turning the page goes to the next chapter. Larger type makes it worse.
- Confirmed: reproduced (app) at 411x914, seen in a picture of the page. A one-cell table of ten 60-word paragraphs has one page. Engine count at 360x640, 18 px, by a helper: 766 characters visible, 3,954 lost. Two columns of 120 words: 1,072 visible, 508 lost.
- Fix: when a row is taller than the page, lay out its cells one after another as ordinary blocks. Splitting cells side by side is nicer, but `page_for_char_offset` needs `char_offset_end` never to go down, which two continuing columns would break.
- Test: one-cell and two-cell rows of three or more pages. Every text run ends inside the page, and every character appears once.
- Resolution: fixed. A row that is taller than a page is set as ordinary blocks, one cell after another, so all its text can be reached. Tests: `table_rows_taller_than_a_page_go_on_over_the_next_ones`, `tall_table_cells_go_on_over_several_pages`.

### 2. [high] A tiny picture in a book closes the whole app
- Where: `crates/kruthi-app/src/covers.rs:106-118` (`decode`), used for covers and for pictures in chapters.
- Failure: `limits.max_alloc` is set, but in `image` 0.25.10 only `ImageReader::decode()` checks the full size against it. `into_decoder()` plus `DynamicImage::from_decoder` does not. A 35-byte GIF that claims 65535x65535 asks for 17 GB. The failure is an abort, so `catch_unwind` cannot help.
- Confirmed: reproduced (app) with memory limited to 6 GB: the book is added, and drawing its page ends with `memory allocation of 17179344900 bytes failed`, SIGABRT. By a helper: the same through the cover while adding a 1 KB book, and with a 65-byte PNG. A valid 1.2 MB PNG of 20000x20000 used 1.6 GB despite the 256 MB limit. Without a memory limit the computer may fill up instead; not tried.
- After a crash, the next start did not reopen the book in the one case tried, as its place had not been saved. So no crash at every start was seen.
- Fix: after `into_decoder()`, return `None` if `decoder.total_bytes() > MAX_PICTURE_BYTES`, and set `max_image_width` and `max_image_height`. Fix finding 8 with it.
- Test: `decode` gives `None` for the 65-byte PNG, the 35-byte GIF, and a valid picture just over the limit.
- Resolution: fixed. The size that a picture claims is checked before it is read (256 MB at most), and a job that breaks no longer ends the worker. Tests: `pictures_that_would_fill_the_memory_are_refused`, `work_goes_on_after_a_job_that_broke`.

### 3. [high] Pictures without a stated size are stretched
- Where: `crates/kruthi-layout/src/paginate.rs:1412-1441` (`fit_image_dimensions`) invents a box; `covers.rs:136-148` (`ready`) stretches the picture to it with `resize_exact`. Nothing reads the picture's real size.
- Failure: portraits, maps, diagrams and scanned plates are flattened or squeezed, and small. A 600x900 picture is laid out at 300x180 as a block, and as a narrow strip inside a paragraph.
- Confirmed: reproduced (app), seen in a picture of the page: a round circle came out as a tall oval. By a helper: in 1,049 EPUBs on this computer (mostly Project Gutenberg and the owner's own), none of 8,520 `<img>` tags, in 577 books, had usable numbers for both sides.
- Fix: read the size from the picture's header when the chapter is loaded, with a limit on bytes, and use it when attributes are missing. Keep the ratio when only one side is given. As a stopgap, fit inside the box without stretching.
- Test: a 600x900 picture without attributes gets a 2:3 box, both as a block and inside a paragraph.
- Resolution: fixed. The size is read from the start of the picture's file (PNG, GIF, JPEG, WebP). Tests: `pictures_have_the_shape_of_their_files`, `pictures_are_not_stretched`, `a_photograph_on_its_side_is_as_wide_as_it_is_shown`.

### 4. [high] On a phone, "Next page" and "Previous page" of a screen reader do not turn the page
- Where: `crates/kruthi-app/src/app/described.rs:168-192` (`press_node`) taps the middle of the area instead of running its action; `add_page_buttons` at `:306`. The middle is at 0.718 of the width, and `tap_page` in `reader/phone.rs` starts the edge at 0.72.
- Failure: someone using TalkBack presses "Next page": the page stays and the buttons appear. By a helper: with the buttons showing, a second press landed on the bar for the place in the book and jumped from (0,0) to chapter 15.
- Confirmed: reproduced (app) at 360x800, 393x852, 411x914 and 430x932. The existing test at `tests.rs:1067` covers a computer window only. Not tried with TalkBack itself.
- Fix: run the action of the area directly.
- Test: at 411x914, with and without the buttons, both actions move exactly one page.
- Resolution: fixed. The two buttons turn the page and do nothing else. Test: `a_screen_reader_turns_one_page_at_a_time`. Also tried on an emulator with real accessibility presses; not with TalkBack itself.

### 5. [high] On a phone, "Stop reading" does not stop while the buttons are shown
- Where: `reader/aloud.rs:194-202` draws the controls at `number_top() - 5`; `reader/phone.rs:367` puts `Track::Book` over the same strip; `app/phone.rs` (`tap`, `track_at` at `:401`) checks tracks before buttons.
- Failure: the person taps Stop. The book jumps to another place and reading aloud goes on. Slower and Faster share the strip (read only).
- Confirmed: reproduced (app) at 411x914: Stop at (68,871) left reading on and moved the place. Without the buttons, Stop works.
- Fix: no track while reading aloud, or let buttons win over tracks.
- Test: start reading, show the buttons, tap each of the three controls; Stop stops and the place does not jump.
- Resolution: fixed. While the book is read aloud, the line for the place in the book gives way to its buttons. Test: `reading_aloud_stops_while_the_buttons_are_shown`.

### 6. [high] The downloads leave out the licences of the software inside them
- Where: `packaging/linux/package.sh:21-22` copies only the fonts' licences and Kruthi's own. A helper found the same in the Mac, Windows and Android packaging.
- Failure: MIT, BSD and Apache-2.0 parts require their notices in every copy given out. The Linux app has 266 packages. This is a legal duty, not a fault that readers see.
- Confirmed: read only, with the list from `cargo deny list` and `cargo tree`. No licence was found that forbids the release. `cssparser`, `cssparser-macros` and `dtoa-short` are MPL-2.0, which also asks for a pointer to their source.
- Fix: make `THIRD-PARTY.txt` with `cargo-about` and put it in all four packages, and in the Android app where it can be read.
- Test: each packaging script fails if the file is missing or empty.
- Resolution: fixed. `packaging/THIRD-PARTY.txt` is in every download and is made by `tools/licences/build.py`; `tools/verify.sh` sees whether it is up to date.

### 7. [high] The dictionary downloads that the app, README and site point to do not exist
- Where: `crates/kruthi-app/src/reader/marks/meaning.rs:37,43`; `README.md:74`; `site/index.html:197`; `site/privacy.html:34`.
- Failure: the button for a dictionary leads to a page that is not there.
- Confirmed: `gh release view dictionaries` answers "release not found". Already known; it waits for the owner's permission.
- Fix: publish that release before the app or the site.
- Test: a manual or separate live check that both addresses answer.
- Resolution: fixed. The owner agreed, and the release `dictionaries` was published on 2026-12-27. Both files were made by `tools/dictionaries/build.py`, looked up in with the engine, and fetched back through the addresses in the app.

## Medium

### 8. [medium] A long, thin picture can use up all memory
- Where: `covers.rs:144-148`: the cheap first step needs both sides to be large (`&&`).
- Failure: a 175 KB PNG of 1000000x60 took 35.6 s and 3.9 GB. A phone would close the app.
- Confirmed: reproduced by a helper on the function itself, not repeated after the disk was full for a few minutes.
- Fix: do the first step when either side is large, or limit each side to about 16,000 pixels.
- Test: such a strip is refused or prepared within a memory budget.
- Resolution: fixed. Such a picture is shrunk in two steps, with a limit for each side. Tests: `a_long_thin_picture_is_prepared_quickly`, `long_strips_are_fitted_in_little_time`.

### 9. [medium] A note just typed is lost if it cannot be saved
- Where: `crates/kruthi-app/src/reader/marks.rs:401-418` (`keep_note`) takes `marks.writing` before saving.
- Failure: with the library locked by another program, or the disk full, a message appears but the words are gone.
- Confirmed: reproduced (app) with a locked library: the window stood still for 5.0 s, then "That could not be saved (…database is locked)", and the note was empty. Full disk: read only.
- Fix: on an error, keep the field open with its text.
- Test: lock the library, save a note, unlock, save again; the words are stored.
- Resolution: fixed. The note stays beside the text and is tried again; closing the book stops once if it still cannot be saved. Test: `a_note_that_cannot_be_saved_is_not_lost`.

### 10. [medium] Places on picture pages are lost
- Where: `crates/kruthi-layout/src/display_list.rs:34-45`: pages with only pictures have the same start and end, so the search steps past them. `crates/kruthi-app/src/reader.rs:432-466` saves only that number, and `go_to_entry` (`:488`) and links drop the correct `page_index` that the engine returns.
- Failure: in a chapter of ten picture pages, any resize or reopening jumps to the last. Choosing a chapter in Contents skips a picture that opens it.
- Confirmed: reproduced (app): on page 2 of 0-9, the window grew by 9 pixels and page 9 appeared. Contents opened page 1 instead of page 0. For a link to a figure, only worked out by a helper.
- Fix: keep the number of the picture with the place, as `PlaceContent::Image(skip)` and `page_for_image` do, and use the `page_index` for Contents and links.
- Test: for every page of a chapter that mixes text and pictures, page to place to page gives the same page.
- Resolution: fixed. A place also says which picture it is. Tests: `pages_of_pictures_keep_their_place`, `a_place_on_a_picture_page_is_kept`.

### 11. [medium] A new edition of a book is either ignored or opens at the wrong words
- Where: `crates/kruthi-app/src/worker.rs:221-241` (`import` copies only `if !file.exists()`, and its own engine does not know the library); `crates/kruthi-core/src/engine.rs:295-298` carries the place over only for an indexed book, and the app never calls `index_book`.
- Failure: someone halfway through a book adds a corrected file.
  - In the same session as the first file, the old text stays and nothing says so.
  - After a restart, the new text opens at the old character number, so at other words.
- Confirmed: both reproduced (app): the words `word2x222` became `word1x222`. With an index, the engine finds the right words. Highlights and bookmarks go through their own, better search.
- Fix: replace the library's copy when the contents differ, and save some words around the place, as highlights do, to find it again. Neither helper noticed the first case; both described only the second.
- Test: add edition 1, turn pages, add edition 2, in the same session and after a restart. Same words on the page, new text in the book.
- Resolution: fixed. Files are named after their contents, and the words around the place are saved with it (schema 5). Tests: `a_new_edition_opens_at_the_same_words`, `a_place_is_found_in_a_new_edition_after_a_restart`, `position_follows_the_text_without_an_index`.

### 12. [medium] Some text of a book is left out, or its words run together
- Where: `crates/kruthi-epub/src/html.rs`: `collect_table_rows` (`:921`), the `"ul" | "ol"` arm (`:717`), `collect_inline_node` (`:1162`), `is_block_tag` (`:1513`).
- Failure:
  - `<caption>` of a table is dropped. 115 of the 1,049 books lose captions.
  - Anything directly in a list but not in `<li>` is dropped, including a list in a list. No case seen in those books.
  - Blocks inside `<center>`, headings, links or `<font>` are joined: `<h1><div>Chapter 1</div><div>The Title</div></h1>` gives "Chapter 1The Title". No case seen, but `display:block` spans were not searched for.
- Confirmed: reproduced (engine) by a helper; code read.
- Fix: give captions before the rows; send other list children through the usual path; treat an inline element that holds blocks as a container.
- Why before release: it changes the character numbers on which saved places and marks rest.
- Test: each example keeps all its words, with breaks between blocks.
- Resolution: fixed. Tests: `no_text_is_left_out_or_joined`, `no_text_of_tables_and_lists_is_left_out`, `blocks_inside_a_line_do_not_run_together`.

### 13. [medium] The app reads a whole chapter again for each frame while a short passage is chosen
- Where: `crates/kruthi-app/src/reader/marks/meaning.rs:87` (`can_look_up`) → `words_of` (`marks.rs:421`) → `chapter_text` (`crates/kruthi-core/src/engine.rs:653`), without a cache. This doubt is **confirmed**.
- Failure: choosing a word in a book with long chapters makes the window slow. A screen reader and the bookmark button read the chapter again too.
- Confirmed: reproduced (app) with Project Gutenberg book 12410, chapter of 209,130 bytes, partly optimised build, busy computer: 10.9 ms for a plain frame, 120.9 ms with a word chosen. Describing the page took 176 ms, a bookmark 235 ms. In an optimised build on a calmer computer: 5.7 ms against 46.2 ms, so about 21 frames in a second; describing the page 85 ms, a bookmark 119 ms.
- Fix: keep the words with the passage when it is chosen, or keep the text of the last chapter.
- Test: count calls of `chapter_text` over ten frames with a chosen word: at most one.
- Resolution: fixed. The engine keeps the text that was asked for last. Test: `text_of_a_chapter_is_read_once`.

### 14. [medium] On Android, "Save notes" can write an empty file
- Where: `android/app/src/main/java/io/github/bebhuvan/kruthi/MainActivity.java:55,277,369`: the text waits in a static field.
- Failure: if Android ends the app while the person chooses where to save, the file is made but stays empty, without a message.
- Confirmed: read only.
- Fix: keep the text in a private file until it is written, or ask for it again from the app; show a message if there is nothing to write.
- Test: on an emulator, end the process while the picker is open, then choose a place.
- Resolution: fixed. The text waits in a private file. Tried on an emulator, with the app ended while the picker was open.

### 15. [medium] The Android part of this branch was never built or tried by GitHub
- Where: `.github/workflows/`; the last Android run was for `79d439e`. `try_on_emulator.py` does not cover TalkBack, reading aloud or dictionaries.
- Failure: a fault that only appears on a phone would reach readers.
- Confirmed: a helper looked at the run list. The Java files compiled here against stand-in resources with no errors; the Rust part for Android was not built.
- Fix: run the checks on this branch, and add these three to the emulator test.
- Resolution: fixed as far as this computer goes. The app was built for Android and tried on an emulator with `try_on_emulator.py`, which now also covers a dictionary, reading aloud and the descriptions for screen readers. GitHub has not run it, as nothing was pushed.

### 16. [medium] Merging would publish a site that describes an app nobody can download yet
- Where: the site is published on every push to `main`; downloads are built only when the tag `beta` moves. That tag was 45 commits behind.
- Failure: the site promises reading aloud, dictionaries and bookmarks, while the download is the older app.
- Confirmed: read only, from the workflows and git history.
- Fix: a written order: dictionaries, betas, then the site; or publish the site by hand.
- Resolution: fixed in writing: `docs/RELEASING.md` gives the order.

---

# B. Can wait

## Medium

### 17. [medium] With "Every evening" on, the app can stay busy without need
- Where: `crates/kruthi-app/src/app.rs:602-604`: the next look at the clock is counted from the last frame, and no frame is drawn while the app is hidden. `Engine.java` (`planTick`) then waits 0 ms again and again.
- Failure: battery use in the background, until Android freezes the app.
- Confirmed: a helper ran a copy of that loop: 1,869 rounds in 2 s. Code read by the lead. Not seen on a phone. A hidden desktop window is likely affected too.
- Fix: remember the moment of the next full hour. Small enough to do before release.
- Test: tick without drawing for more than an hour; `wake_at` is always in the future.
- Resolution: fixed. Test: `the_clock_is_looked_at_later_and_not_at_once`.

### 18. [medium] If the library cannot be opened, the desktop app closes without a word
- Where: `crates/kruthi-app/src/main.rs` (`eprintln!`, and no console on Windows).
- Failure: with a damaged library, or one from a newer Kruthi, the person clicks the icon and nothing happens.
- Confirmed: a helper ran the Linux program with both: text in the terminal only, exit code 1. Windows: read only.
- Fix: a message box that names the folder, with its own words for "made by a newer Kruthi". Consider a copy of the library before an upgrade.
- Test: each error gives the right words.
- Resolution: fixed. A message box says why, in words. Test: `a_library_that_cannot_be_opened_is_explained`.

### 19. [medium] A library folder that was moved opens no books
- Where: `crates/kruthi-app/src/library.rs:147`: the full path saved in the library always wins.
- Failure: after copying the folder to a new computer with another user name, notes and covers are there, but every book says that its file is gone.
- Confirmed: reproduced by a helper through the app's own code.
- Fix: if the saved path does not exist, use `folders.book_file(id)`.
- Test: add a book, rename the folder, open the book.
- Resolution: fixed. Test: `a_library_that_was_moved_still_opens`.

### 20. [medium] Two open copies and a wrong clock can bring back an older note
- Where: `crates/kruthi-store/src/sync.rs:442-476`: the clock is ticked from memory, without reading `last_hlc` again. Opening a book replays the log (`library.rs:66`).
- Failure: the clock was once 5.5 hours ahead, and two windows are open. The note written later in window 2 is replaced by the older one of window 1 when the book is next opened. The later text stays only in the log.
- Confirmed: reproduced (engine) by a helper. Rare, but silent.
- Fix: read `last_hlc` inside the transaction and move the clock past it.
- Test: two `Store`s on one file, with `last_hlc` in the future.
- Resolution: fixed. The last time is read in the same transaction that writes the new one. Test: `the_last_change_wins_with_two_open_copies_and_a_clock_that_was_ahead`.

### 21. [medium] After a new edition, a mark can sit on other words
- Where: `crates/kruthi-core/src/engine.rs:1236-1262` accepts the same words at the old place without looking at the text around them. `crates/kruthi-layout/src/locator.rs:649-687` accepts the first match of the book's internal address as certain.
- Failure: a mark on "The", or on a refrain in a hymn, moves to another "The" or another verse.
- Confirmed: reproduced (engine) by a helper for both.
- Fix: take either shortcut only if the text on both sides also matches.
- Test: the refrain and "The" cases; `resolve_highlights` and `resolve_highlight` agree.
- Resolution: fixed. Both shortcuts need the text on both sides to match. Test: `marks_on_common_words_do_not_move_to_other_ones`.

### 22. [medium] One odd book can block the adding of others
- Where: `crates/kruthi-app/src/worker.rs:170` (`run_books`), `count_words`, `read_text`: no limit per book, repeated chapters are read again, and no `catch_unwind`.
- Failure: a 34 KB book that lists one chapter 200 times made 1.45 GB of text in 35.6 s. Other books wait meanwhile. If a book ever made the worker panic, adding would stop until a restart; no such book was found.
- Confirmed: reproduced (engine) by a helper; the panic case is read only.
- Fix: a limit on text per book, skip repeated chapters, and catch panics for each job.
- Test: that book stays under the limit; a job that panics does not stop the next.
- Resolution: fixed. Tests: `a_chapter_listed_hundreds_of_times_is_read_once`, `work_goes_on_after_a_job_that_broke`.

### 23. [medium] The app contains a network client that it does not use
- Where: `crates/kruthi-ai/Cargo.toml:9` (`default = ["http-ureq"]`), reached through `kruthi-core`.
- Failure: "never uses the internet" is true, but cannot be shown from the parts list. It is also more code to keep safe.
- Confirmed: `cargo tree`; no call was found in the app. On Linux a helper found no such functions left in the finished program.
- Fix: make `kruthi-ai` optional and off for the apps, and let GitHub fail if `ureq` or `rustls` appears in `cargo tree -p kruthi-app` or `-p kruthi-android`.
- Resolution: fixed. The apps are built without the network part, and `tools/verify.sh` fails if it comes back.

### 24. [medium] The automatic checks have gaps
- Where: `.github/workflows/`.
- Failure and fix:
  - No `verify` command; clippy, advisories, gitleaks and the tests of `kruthi-ai` and `kruthi-cli` are not run. Leave out a format check, as the code is formatted by hand.
  - Actions are named by movable tags (`actions/checkout@v6`) in jobs that may write; pin them to commits.
  - `cargo-zigbuild` and `ziglang` are installed without versions (`beta.yml`).
  - Beta files are replaced one by one and a run can be cancelled halfway, so downloads can be mixed. No checksums, and every build calls itself 0.1.0.
  - Dependabot alerts are off, and `main` is not protected.
- Confirmed: read only; the settings were read from GitHub by a helper.
- Resolution: fixed: `tools/verify.sh`, pinned actions and tools, checksums. With the owner's agreement, Dependabot alerts were turned on, and `main` can no longer be deleted or have its history overwritten.

### 25. [medium] Closing and quickly reopening on Android may leave a dead screen
- Where: `MainActivity.java`, `onDestroy` (`engine.setListener(null)`), and `Engine.java` (`removeSurface`).
- Failure: the old window's goodbye can arrive after the new one has signed in, and remove the new one's listener or surface.
- Confirmed: read only; not tried.
- Fix: clear the listener or surface only if it is still one's own.
- Resolution: fixed. A window only takes away its own listener and surface. Not tried on its own.

### 26. [medium] Reopening from Recents can add the same file again
- Where: `MainActivity.java`, `onCreate` and `take`.
- Failure: a book opened from Files is taken again when the app returns from the list of recent apps. If the permission has ended, an error appears instead of the book being read.
- Confirmed: read only.
- Fix: ignore the intent with `FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY`.
- Resolution: fixed. An intent from the list of recent apps is ignored. Not tried on its own.

### 27. [medium] README, architecture and privacy page say things that are not so
- `README.md:15`: iOS and web versions, and "fastest". Neither version exists; no comparison was found.
- `README.md:20,22`: AI with one's own key reads like a part of the app. No screen offers it.
- `README.md:27-37`: leaves out `kruthi-android`.
- `docs/ARCHITECTURE.md:70`: "zero bloated transitive dependency trees", against 266 packages.
- `docs/ARCHITECTURE.md:114` and `site/privacy.html:35`: speech goes to the system's voices "and nowhere else". Voices that need the internet are left out on Android only. A computer's own voice may use it.
- `site/privacy.html:30`: "stored solely on your device". `res/xml/data_extraction.xml` leaves out cloud backup but not moving to a new phone.
- `README.md:78`, `site/index.html:200`: support for screen readers, until finding 4 is fixed.
- Confirmed: read against the code. Benchmark figures and the site's size claim were not checked.
- Fix: correct these sentences in the same change as the code. The privacy ones are worth doing before release.
- Resolution: fixed in README, `docs/ARCHITECTURE.md` and `site/privacy.html`.

### 28. [medium] A very long chapter cannot be read at all
- Where: `crates/kruthi-epub/src/limits.rs:43` (`MAX_CHAPTER_CHARS`, 8,000,000).
- Failure: one real book here, a volume of the Oxford English Dictionary with 11.8 MB in one file, shows only "This part of the book could not be read."
- Confirmed: reproduced (engine) by a helper; 1 of 1,049 books.
- Fix: split such chapters, or say that the chapter is too large.
- Resolution: fixed. The limit is 16,000,000 characters. The dictionary volume that failed, with a chapter of 11.8 MB, opens.

## Low

### 29. [low] Stopping and quickly restarting speech on Linux can skip a sentence
- Where: `crates/kruthi-app/src/window/voice.rs:107`. After Stop, the old thread runs `spd-say -C`.
- Failure: this can arrive after the next sentence has begun. It also cancels the speech of every program, so probably the Orca screen reader too. It runs even if `espeak-ng` was speaking.
- Confirmed: with a stand-in for `spd-say`, the cancel came 4 ms after the new sentence started. The effect on Orca is from knowledge of the tool; the real one is not installed.
- Fix: wait for the old thread before starting again, and cancel only one's own messages. Test: the order of calls with such a stand-in.
- Resolution: fixed. Kruthi talks to Speech Dispatcher itself and silences only its own words; a new voice waits for the one before. Tests in `window/voice/dispatcher.rs`, against a stand-in service. Not heard with a real one.

### 30. [low] One unknown setting puts all settings back
- Where: `crates/kruthi-app/src/settings.rs:559`. Reproduced (app): a typeface from a newer version reset size and paper too.
- Fix: read each setting by itself. Test: one unknown value leaves the others.
- Resolution: fixed. Test: `one_unknown_setting_leaves_the_others`.

### 31. [low] An older Kruthi shows bookmarks as yellow marks
- Reproduced (engine) by a helper with the code of the tag `beta`. Recolouring or deleting one there loses the bookmark. Only for someone who goes back to the older app.
- Fix: accept it, and say so in the release notes.
- Resolution: accepted, as suggested. Older versions now refuse the library altogether, as its schema is newer. `packaging/beta.md` says so.

### 32. [low] A note can be overwritten from a second window
- Where: `update_highlight_note` in `engine.rs`. Reproduced (engine) by a helper. Fix: pass the text that the window started from, and keep both if it differs.
- Resolution: fixed. If the note was changed elsewhere, both texts are kept. Test: `a_note_changed_in_two_windows_keeps_both`.

### 33. [low] A damaged dictionary file can never be repaired in the app
- Where: `crates/kruthi-store/src/dictionary.rs:115`. Reproduced (engine) by a helper: adding a good dictionary is refused as unreadable. Fix: make the file anew when it is damaged.
- Resolution: fixed. Test: `a_damaged_file_of_dictionaries_is_made_anew`.

### 34. [low] Kannada words written with a joiner are not found in the dictionary
- Where: `dictionary.rs:110` (`key`). Reproduced (engine) by a helper: ಹಾಲ್ಗಡಲು is found, but not with ZWNJ in it. Not measured in real books. Fix: drop the joiner's stand-in mark on both sides. Do it before the dictionaries are published, as those already added must be added again.
- Resolution: fixed. Joiners are left out when words are compared. Tested with the other forms of words in `dictionary.rs`.

### 35. [low] A hostile dictionary can take much time and memory
- Where: `dictionary.rs:21`. Reproduced by a helper: 97 KB took 18 s; 194 KB used 594 MB. Fix: limits on rows and on the length of a line.
- Resolution: fixed. The file is read line by line, with limits. Test: `a_dictionary_far_larger_than_any_other_is_refused`.

### 36. [low] Line breaks pasted on a phone glue words together
- Where: `crates/kruthi-app/src/app/phone.rs:194` (`set_typed`). Reproduced (app): "first linesecond line". Fix: turn them into spaces, as on a computer.
- Resolution: fixed. Test: `lines_that_are_pasted_on_a_phone_stay_apart`.

### 37. [low] Long notes stop without a word
- Where: `crates/kruthi-app/src/app.rs:207`: 4,000 bytes, about 1,333 Kannada letters. Read only. Fix: count letters, and show the limit.
- Resolution: fixed. The limit counts characters, not bytes, and a notice says when it is reached. Test: `long_kannada_notes_have_room`.

### 38. [low] Pages with only a picture cannot be bookmarked
- Where: `reader/bookmarks.rs:109`. Reproduced (app); a message says so. Fix together with finding 10.
- Resolution: fixed, with finding 10.

### 39. [low] Saved notes can lack page numbers
- Where: `notes_screen.rs:319`, if pages were not yet counted. Read only. Fix: wait for the count, or say so.
- Resolution: fixed. Saving waits until the pages are counted.

### 40. [low] Adding a book again does not repair a damaged copy
- Where: `worker.rs:232`; copies are also not flushed to disk before renaming. Read only. Fix with finding 11.
- Resolution: fixed. Contents are compared, and a copy is flushed to disk before it gets its name. Test: `a_damaged_copy_is_repaired_by_adding_the_book_again`.

### 41. [low] Smaller faults in how pages are set
- By a helper, reproduced (engine):
  - A picture in a padded paragraph loses its bottom edge (`paginate.rs:519,1778`).
  - A plain `<span>` inside a word gives slightly wrong spacing (`paginate.rs:1929-1957`).
  - A very long first word after an indent can pass the right edge (`:1502-1519`).
  - A "word" of 2,000,000 letters takes 18.9 s (`shaping.rs:848`).
- Resolution: fixed. Tests include `a_long_first_word_stays_within_the_margin` and `a_word_of_a_million_letters_does_not_take_quadratic_time`.

### 42. [low] Some unusual or old EPUBs lose parts
- By a helper, reproduced (engine):
  - Accented or Kannada file names stored in two ways, and Latin-1 names (`%E9`), make a chapter unreadable.
  - About 130 nested `<div>`s, and text in `CDATA`, are dropped without a warning.
  - An empty `<spine/>` opens a book without chapters.
  - Very old OEB books have no title or author.
- Resolution: fixed. Tests: `files_are_found_however_their_names_are_stored`, `text_that_is_nested_deeply_or_literal_is_kept`, `old_and_unfinished_packages_are_understood`.

### 43. [low] Smaller Android faults
- Read only, mostly by a helper:
  - `Incoming.java:87-102` has no limit on file size.
  - Any speech error is shown as "no voice" (`Voice.java`, `aloud.rs:122`).
  - Speech goes on during a call or when headphones are pulled out.
  - Only touch exploration turns descriptions on (`Described.java`, `update`), so Switch Access users get none.
- Resolution: fixed: limits on size, a message for each kind of failure, silence for calls and unplugged headphones, and descriptions for every accessibility service. These need a real phone to be tried.

### 44. [low] Smaller points of privacy and safety
- Read only: on Linux, the sentence being read is visible in the list of processes. Windows starts `powershell.exe` by name, not by full path. The site has no Content-Security-Policy, and `site/index.html` does not link the privacy page.
- Resolution: fixed. Speech Dispatcher and eSpeak get the text without it showing in the list of processes, PowerShell is started by its full path, and the site has a Content-Security-Policy and a link to the privacy page.

### 45. [low] `chrono` is no longer maintained
- RUSTSEC-2026-0543; not a known hole. It is used only for the local time. Fix: replace it, or note the reason to keep it.
- Resolution: fixed. `jiff` took its place; the reason is in `docs/ARCHITECTURE.md`.

### 46. [low] The command-line tool prints control characters from books
- Where: `crates/kruthi-cli/src/commands.rs:63-88,210-215,324-333,413-422`. Reproduced by a helper. It is not part of the downloads. Fix: replace them. `kruthi-cli … | head` also panics.
- Resolution: fixed. Test: `text_from_a_book_cannot_change_the_terminal`.

### 47. [low] Fix the AI and sync code before it is ever switched on
- No app calls it today. By a helper:
  - An API key in `x-api-key` follows a redirect to another host (reproduced with a false key on this computer).
  - `HttpRequest` prints its headers, with the key, through `Debug` (read only).
  - One wrong sync entry can make a book impossible to open (reproduced).
- Resolution: fixed. Tests: `a_key_does_not_follow_to_another_address`, `a_request_is_printed_without_its_secrets`, `a_wrong_entry_does_not_stop_a_book_from_opening`.

---

# The known doubts

| Doubt | Answer |
|---|---|
| Bookmarks kept as a kind of highlight | This version is right everywhere: notes page, export, margin marks and AI context all go through the engine, which leaves them out. The command-line tool lists no highlights. `Store::list_highlights` and the sync export do include them, so new users of those must filter. Older app: finding 31. |
| `can_look_up` reads a chapter for each frame | Yes. Finding 13. |
| `spd-say -C` | Can cut off the next sentence, and probably other programs. Finding 29. |
| Two copies on one library | The database is not harmed: 8 processes, 3 rounds, every entry present. Notes can suffer in findings 9, 20 and 32. |
| Never uses the internet | Android: yes, it has no permission for it. Computer: no use found, but see finding 23 for unused code and 27 for voices. |

# Checked, and no fault found

- Upgrades from three older library versions, also when killed at 7 moments; a newer library is refused unchanged.
- 200,000 random searches without an error.
- Over 157,000 pages of made-up chapters: outside tables, every character was on exactly one page.
- All 1,049 EPUBs opened; the only chapter that failed is in finding 28. 600 damaged small books gave no panic.
- Reading aloud in seven books, one in Kannada: no sentence missed, never backwards.
- Zip bombs, `../` names, and deep XML and CSS were refused or handled. Links open only http, https, mailto and tel.

# Not checked

- A real phone, an emulator, TalkBack, Windows, a Mac, or a real voice.
- The Rust part built for Android, and whether long chapters make Android say that the app does not respond.
- The app in a real window on this computer.
- A full disk, a power cut, or a network drive.
- The contents of the dictionary files, and the benchmark figures in the README.
- Harmful JPEG and WebP pictures; only PNG and GIF were tried. All go through the code in finding 2.
- Commercial books are hardly represented among the 1,049.
- Merging of sync entries in random order, as no app uses sync.

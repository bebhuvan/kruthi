# Review 0002: usability and everyday reading, after first user feedback

Reviewed up to: `64741fc` (branch `fix/qol-and-feedback`, on top of `8783a76` / `beta`)
Method: four independent reviewers driving `crates/kruthi-app/examples/screens.rs` across desktop (`720x560` to `1440x900`), phone (`320x568` to `430x932`), and Android tablet (`768x1024`) viewports, visually inspecting rendered PNGs and screen-reader trees (`describe`), plus code inspection of `android/`, `site/`, and `packaging/`.

## In plain words

Review 0001 checked safety, crashes, and engine correctness. This review checked what everyday readers run into when using Kruthi with a mouse, keyboard, or finger. All findings below were reproduced in rendered frames or verified in the platform bridge, without adding settings bloat or modal dialogs.

---

# A. High

### 1. [high] Android tablets and unfolded foldables (`width >= 600dp`) draw desktop screens while receiving touch and Android keyboard input
- Where: `MainActivity.java:86` unlocks rotation at `smallestScreenWidthDp >= 600`; `crates/kruthi-app/src/app/phone.rs:118` (`is_phone`) switches to desktop screens at `cv.width >= 600.0`, while all input still comes through `Native.touch` and Android IME insets.
- Failure:
  1. Swiping a page sets `self.phone.settling`, which desktop `draw_reading` never advances (`move_page` is only in `draw_phone_reading`), so swipes appear frozen and then turn the page on the next button tap.
  2. Holding a word does nothing (`held_since` checks `self.is_phone()`), making multi-word highlighting, notes, and `Meaning` lookup impossible on an Android tablet.
  3. On-screen keyboards (`insets.keyboard`) and status bars (`insets.top`) cover top bars and bottom fields (`Note`, `ShelfName`, `Arrivals`), `Arrivals` rows scroll sideways only when dragged vertically (`sideways = false`), and dead desktop controls appear (`"Or drop EPUB files..."`, `"Choose a folder"`, `"Open the folder"`).
- Confirmed: reproduced (app) in rendered PNGs at `768x1024@2` with `insets=36,24` and `keyboard=340`.
- Resolution: fixed in `app.rs`, `app/phone.rs`, `reader/phone.rs`, `library_screens.rs`, `settings_screen.rs`, and `bridge.rs` (`let_go_of_page` turns immediately when `!is_phone()`, `Touch::Down` starts word-hold on wide touch screens, `nav_top` and `foot` honour `insets.top`/`insets.keyboard`, `Arrivals`/`Choices` scroll sideways, and `has_folders = false` on Android hides folder pickers). Tested by `tests::phone::an_android_tablet_turns_pages_holds_words_and_hides_folder_buttons`.

### 2. [high] Hiding the Android keyboard with the system `▼` button prevents reopening it on the active field
- Where: `android/app/src/main/java/io/github/bebhuvan/kruthi/MainActivity.java:572-587` (`setField`) returns early when `Objects.equals(this.field, field)`.
- Failure: dismissing the keyboard with Android's system hide button leaves `self.field` unchanged (`"find"`, `"note"`, `"shelf"`). Tapping the text field again emits `"caret"` without changing `"field"`, so `showSoftInput` is never called again.
- Resolution: fixed in `MainActivity.java` (`case "caret":` re-invokes `keyboard.showSoftInput(typing, 0)` whenever `field != null`).

### 3. [high] First-run mouse-only dead-end when opening `Settings` or importing a DRM/unreadable file before any valid book
- Where: `crates/kruthi-app/src/app.rs:885-895` (`nav_within`), `crates/kruthi-app/src/settings_screen.rs:167-169`, `crates/kruthi-app/src/library_screens.rs:671-735`.
- Failure: when `lib.books.is_empty()`, the top bar shows only `"Settings"`. Clicking `"Settings"` before adding a book—or importing a DRM-protected/corrupted file (which lands on `Screen::Arrivals` with no file picker buttons)—leaves `"Settings"` as the only button in the window, with no mouse path back to `"Add books"`.
- Confirmed: reproduced (app) in rendered PNGs at `1440x900`.
- Resolution: fixed in `app.rs` (`nav_within` shows `"Add books"` beside `"Settings"` when `lib.books.is_empty()`) and `library_screens.rs` / `library_screens/phone.rs` (`draw_arrivals` offers `"Choose files"` below failed-import reports when `books.is_empty()`). Tested by `tests::first_run_settings_and_failed_imports_lead_back_to_adding_books`.

### 4. [high] Overlapping buttons and clipped text at supported desktop window sizes (`720x560` to `1060x768`)
- Where: `crates/kruthi-app/src/library_screens.rs` (`draw_edit`, `draw_arrivals`, `draw_removed`) and `crates/kruthi-app/src/reader/marks.rs:747-767` (`draw_tools`).
- Failure:
  1. At Kruthi's `720x560` minimum window size (`window.rs:153`), `Screen::Edit` stamps `"New"` directly over `"Done"`, `Screen::Arrivals` draws covers over DRM/error messages, and `Screen::Removed` wraps body text over `"Undo"`. Even at `1024x768`, shelf validation notices on `Screen::Edit` collide over `"Remove from Kruthi"`.
  2. In `920..1060px` two-page mode (`Pages::Two`), selecting or clicking a marked word on the right-hand page starts the bottom tools bar at `sheet.x[1]`, slicing `"Remove"` off the right edge of the window.
- Confirmed: reproduced (app) in rendered PNGs at `720x560`, `800x600`, and `1024x768`.
- Resolution: fixed in `library_screens.rs` (`draw_edit` scrolls and clips its right column above `line`, `draw_arrivals` keeps `line` clear of multi-line reports, `draw_removed` scales down in short windows) and `reader/marks.rs` (`draw_tools` anchors and fits within the window width). Tested by `tests::small_windows_and_mouse_controls_stay_clear_and_reachable`.

### 5. [high] Pressing `Enter` on a finished book's page (`Screen::Book`) reopens it mid-book and strips its `Finished` status
- Where: `crates/kruthi-app/src/app.rs:1450-1452` sends `from_start: false` unconditionally on `Key::Enter`, while `reader.rs:365` sets `moved_at = Some(Instant::now())`.
- Failure: a book marked finished on Page 5 shows `"Read again"` on `Screen::Book`, yet pressing `Enter` opens Page 5 and overwrites `percentage = 1.0` back to `5/29`, moving the book out of `Finished` into `Reading`.
- Confirmed: reproduced (app).
- Resolution: fixed in `app.rs` (`Key::Enter` on `Screen::Book(id)` sets `from_start = !b.is_being_read()`) and `library_screens.rs` (clicking the hero cover does the same). Tested by `tests::pressing_enter_on_a_finished_book_reads_it_from_the_beginning`.

### 6. [high] Word selection and `Meaning` lookup fail on footnoted words, en-dashes, quoted Kannada stems, and 1-akshara Kannada roots
- Where: `crates/kruthi-app/src/reader/marks.rs:109-129` (`whole_words`) and `crates/kruthi-store/src/dictionary.rs:241, 348`.
- Failure:
  1. Double-clicking or holding a word followed by a superscript footnote number (`circulation.¹` in `moby-dick.epub`, `ಪುಸ್ತಕ¹`, `manuscript²`) selects the digit and fails lookup (`"circulation.1 — Open English WordNet does not have this word."`).
  2. Words joined by en-dash `–` (`ago–never`, `ಮನೆ–ಮಠ`), `--` (`mind--how`), or `/` select as one unfindable token.
  3. Quoted Kannada stems with case suffixes (`“ಮನೆ”ಯಲ್ಲಿ`) and inflected 1-akshara Kannada roots (`ಸ್ತ್ರೀಯರನ್ನು` -> `ಸ್ತ್ರೀ`, `ಕೈಯಲ್ಲಿ` -> `ಕೈ`) fail lookup because `dictionary.rs` leaves internal quotes and rejects `count < 2` akshara stems.
- Confirmed: reproduced (app) with English and Kannada dictionaries.
- Resolution: fixed in `reader/marks.rs` (`whole_words` splits on `–`, `―`, `/`, `--` and trims trailing footnote superscripts/digits) and `kruthi-store/src/dictionary.rs` (trims footnote numbers, strips internal quotes on Kannada stems, and allows inflected 1-akshara roots). Tested by `reader::marks::tests::passages_are_made_of_whole_words` and `dictionary::tests`.

### 7. [high] Opening `"All settings"` after jumping to a note from `Notes` loses the note's page and `"All notes"` return path
- Where: `crates/kruthi-app/src/settings_screen.rs:72-94` (`open_settings` / `leave_settings`).
- Failure: `open_settings` closes the `Reader` (dropping the unsaved note `place`, `back_to: Some(Screen::Notes)`, and `history`), and `leave_settings` reopens the book at its persisted reading progress on another page with `"Shelves"` instead of `"All notes"`.
- Confirmed: reproduced (app).
- Resolution: fixed in `settings_screen.rs` (`ReaderReturn` restores `place`, `at_cover`, `back_to`, `history`, and `moved_at` state across `open_settings` / `leave_settings`). Tested by `tests::settings_opened_from_a_note_keep_the_note_page_and_all_notes_way_back`.

### 8. [high] Multi-chapter-per-file (`#fragment`) EPUBs lose TOC page numbers, highlight Chapter 1 throughout the book, and group all `Find` hits under Chapter 1
- Where: `crates/kruthi-app/src/reader.rs:198-202, 1225-1229`, `crates/kruthi-app/src/reader/phone.rs:204-208, 505-509`, `crates/kruthi-app/src/reader/find.rs:447`.
- Failure: Project Gutenberg and anthology EPUBs that place several chapters in one XHTML spine file use `#fragment` TOC links. `entry_at` checks only `spine_index`, and TOC drawing filters out `entry.fragment.is_some()`, leaving all TOC page numbers blank and reporting Chapter 1 on every page and every `Find` result.
- Confirmed: reproduced (app) on Desktop and Phone.
- Resolution: fixed in `reader.rs`, `reader/phone.rs`, and `reader/find.rs` (`toc_places` resolves `#fragment` entries to character offsets for TOC page numbers, active section highlighting, phone footer chapter names, and `Find` result headings). Tested by `tests::chapters_in_one_file_have_their_own_places_and_contents`.

### 9. [high] Transparent-background PNG diagrams and equations disappear black-on-black on `Paper::Night`
- Where: `crates/kruthi-app/src/reader.rs:1083-1091`.
- Failure: technical diagrams, equations, and publisher colophons saved as black line-art on transparent PNGs render directly onto `#17191c` (`~1.16:1` contrast), becoming invisible in Night mode while opaque white diagrams right below them remain legible.
- Confirmed: reproduced (app) in rendered PNGs on `Paper::Night`.
- Resolution: fixed in `canvas.rs` (`pixmap_has_transparency`) and `reader.rs` (draws a rounded soft light mat behind transparent images on `Paper::Night`). Verified in rendered Night PNGs.

### 10. [high] `Benne` Kannada font collides subscript ottaksharas into the vowel arches of the line below, and phone highlight tools clip `"Remove"` on 320–360dp screens
- Where: `crates/kruthi-layout/src/paginate.rs:1659` (`indic_line_height`, where `Benne` declares `hhea = 1.000`), `crates/kruthi-app/src/reader/marks/phone.rs:253-256`, and `crates/kruthi-app/src/library_screens/phone.rs:79-82, 665-732`.
- Failure:
  1. `Benne`'s `1.000` `hhea` metric bypasses Indic line-height expansion, crashing `ಶ್ರೀಮದ್ಭಗವ-` subscripts into `ದ್ಗೀತಾ` on the next line.
  2. On 320–360dp phones, the 4-button highlight sheet (`Meaning | Change note | Copy/Copied | Remove`) clips `"Remove"` at the right edge, and Phone `Edit` draws unwrapped red notices across scrolled cover thumbnails without a top-bar clip rect.
- Confirmed: reproduced (app) in rendered PNGs.
- Resolution: fixed in `kruthi-layout/src/paginate.rs` (`indic_line_height` floors Indic `line_height_em` at `1.65`), `reader/marks/phone.rs` (`draw_phone_tools` adapts font size and gap on narrow phones), and `library_screens/phone.rs` (`draw_phone_edit` clips scrolling body below the top bar and wraps notices). Tested by `tests::phone::compact_phones_fit_mark_tools_and_arrivals_choices`.

---

# B. Medium & Low

### 11. [medium] Single-line text fields scroll unfocused long titles to the end and jump the caret to `text.len()` on every click
- Where: `crates/kruthi-app/src/app.rs:968, 1389-1437, 1789-1791`.
- Failure: unfocused Title/Author fields on `Edit` slice off the start of long titles (`"of Robinson Crusoe..."`), clicking anywhere in a single-line field jumps the caret to the end, and `FindInBook` does not clear on first `Escape` or `Ctrl+Backspace`.
- Resolution: fixed in `app.rs` and `window.rs` (`draw_field` shows shortened text from `shift = 0.0` when unfocused, `Action::Focus` places the caret at the clicked grapheme via `field_areas`, and `Key::WordBackspace` deletes a word on `Ctrl+Backspace` / `Option+Backspace`). Tested by `tests::small_windows_and_mouse_controls_stay_clear_and_reachable`.

### 12. [medium] Desktop reader & mouse ergonomics: progress-bar drag selects bottom text, `Size` knob cannot be dragged with a mouse, `MouseButton::Back` closes the book instead of popping link history, and tiny `<sup>` footnotes have a 1–2px miss dead-zone
- Where: `crates/kruthi-app/src/reader/marks.rs:238`, `crates/kruthi-app/src/app.rs:1202-1245`, `crates/kruthi-app/src/window.rs:472`, `crates/kruthi-app/src/reader/phone.rs:27`, `crates/kruthi-app/src/reader.rs:698`, `crates/kruthi-app/src/reader/bookmarks.rs:152`.
- Resolution: fixed (`take_hold` bounds selection vertically to page text, `active_track` enables mouse dragging on `Track::Size`, `Input::NavigateBack` pops link history before closing the book, `link_at` / `NEAR` widen `<sup>` footnote tolerance, and the desktop bookmark ribbon clears `"Aa"`). Tested by `tests::chapters_in_one_file_have_their_own_places_and_contents` and `tests::small_windows_and_mouse_controls_stay_clear_and_reachable`.

### 13. [medium] Compact phone layout & navigation: `Arrivals` choices clip under nav bar on 320–360dp, `Shelves` `"New shelf"` exits on Android Back, `Book` forgets `Shelf`/`Notes` back origin, and picking a wrong file for `"Choose the file"` dictionary closes the open book
- Where: `crates/kruthi-app/src/library_screens/phone.rs:126, 544`, `crates/kruthi-app/src/reader/marks/phone.rs:131`, `crates/kruthi-app/src/app/phone.rs:141, 237, 263`, `crates/kruthi-android/src/bridge.rs:401`, `MainActivity.java:254`.
- Resolution: fixed (`draw_phone_arrivals` and `draw_phone_places` fit `320`–`360dp` screens, `can_go_back` covers `FieldId::ShelfName`, `before_book` / `leave_book` preserve `Shelf`/`All`/`Notes` origin, and `add_dictionary` / `PICK_DICTIONARY` handles wrong files without closing the open book). Tested by `tests::phone::going_back_remembers_where_a_book_came_from_and_wrong_dictionary_keeps_book_open` and `tests::phone::compact_phones_fit_mark_tools_and_arrivals_choices`.

### 14. [medium] Kannada typography & layout polish: `Setter::shorten` cuts mid-akshara, `Aa` lacks Kannada font choices, Latin `Face::scale()` shrinks Kannada text, bold Kannada has no weight contrast, Phone `last_whole_line` clips ottaksharas, `<figure>` orphans `<figcaption>`, and negative `text-indent` clips at `x < 0`
- Where: `crates/kruthi-app/src/canvas.rs:293, 364`, `crates/kruthi-app/src/reader/controls.rs:32`, `crates/kruthi-app/src/reader.rs:237, 1018, 1071`, `crates/kruthi-app/src/reader/phone.rs:301`, `crates/kruthi-layout/src/paginate.rs:619, 755`, `crates/kruthi-epub/src/css.rs:1623`, `crates/kruthi-epub/src/toc.rs:420`, `crates/kruthi-core/src/opening.rs:111`.
- Resolution: fixed (`Setter::shorten` and `find::around` snap to `letters()` aksharas, `Aa` shows Kannada typeface cards on Kannada books, Kannada books keep unscaled point size and synthetic bold, `last_whole_line` uses full glyph height, `<figure>` scales images to keep `<figcaption>` on the same page, negative `text-indent` clamps to `-inner.x` with `TextAlign::Left`, and `opening.rs` spaces `<br/>`).

### 15. [low] TalkBack, AccessKit, Read Aloud `AudioFocus`, `All books` finished status, website first-open instructions & mobile contrast, and macOS `.epub` association
- Where: `crates/kruthi-app/src/app/described.rs`, `crates/kruthi-app/src/reader/marks/phone.rs:286`, `crates/kruthi-app/src/reader/aloud.rs:198`, `crates/kruthi-app/src/library_screens.rs:568`, `crates/kruthi-app/src/window.rs:259`, `site/index.html`, `site/style.css`, `packaging/mac/Info.plist`.
- Resolution: fixed (`described.rs` drops surface-covered `Said` items, pauses `cv.said` on decorative plain covers and `Settings` samples, names Kannada typefaces and plain-cover swatches, and wires phone note `"Done"` to `Action::FinishNote`; `aloud.rs` emits `Request::Hush` at end-of-book; `All books` shows `"Finished"` / `"ಮುಗಿದಿದೆ"`; `site/` adds Windows/Mac first-open guidance and high-contrast mobile footer; `packaging/mac/Info.plist` registers `.epub`).

---

# Consciously left as designed (no bloat)

- **White library chrome with Night book pages:** `App::palette` (`app.rs:604`) scopes paper tints and `Paper::Night` to book pages (and the live `Settings` sample), while shelves and plain-cover palettes are tuned for daylight paper. Putting Kannada typeface choices inside the dark `Aa` panel removes the main reason night readers had to leave `Screen::Reading` for `Screen::Settings`; a full dark theme for library shelves is left for a dedicated future design pass.
- **Bundled `Benne` font binary:** Fixing `indic_line_height` stops `Benne` line-to-line ottakshara collisions without breaking existing `settings.json` files or font licences; `Benne`'s upstream `ಸ್ತ್ರೀ` ligature quirk can be revisited if a drop-in SIL-OFL serif replacement is chosen later.

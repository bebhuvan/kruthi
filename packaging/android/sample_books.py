#!/usr/bin/env python3
"""Write a few small EPUB files to try the app with: sample_books.py FOLDER

The words are from books that are in the public domain.
"""

import sys
import zipfile
from html import escape
from pathlib import Path

LIGHTHOUSE = [
    "“Yes, of course, if it’s fine tomorrow,” said Mrs. Ramsay. “But you’ll have to be up with "
    "the lark,” she added.",
    "To her son these words conveyed an extraordinary joy, as if it were settled, the expedition "
    "were bound to take place, and the wonder to which he had looked forward, for years and years "
    "it seemed, was, after a night’s darkness and a day’s sail, within touch.",
    "“But,” said his father, stopping in front of the drawing-room window, “it won’t be fine.”",
]
MOBY = [
    "Call me Ishmael. Some years ago—never mind how long precisely—having little or no money in my "
    "purse, and nothing particular to interest me on shore, I thought I would sail about a little "
    "and see the watery part of the world. It is a way I have of driving off the spleen and "
    "regulating the circulation.",
    "Whenever I find myself growing grim about the mouth; whenever it is a damp, drizzly November "
    "in my soul; whenever I find myself involuntarily pausing before coffin warehouses, and "
    "bringing up the rear of every funeral I meet; then, I account it high time to get to sea as "
    "soon as I can.",
    "There is nothing surprising in this. If they but knew it, almost all men in their degree, "
    "some time or other, cherish very nearly the same feelings towards the ocean with me.",
]
VACHANA = [
    "ಕಳಬೇಡ, ಕೊಲಬೇಡ, ಹುಸಿಯ ನುಡಿಯಲು ಬೇಡ,",
    "ಮುನಿಯಬೇಡ, ಅನ್ಯರಿಗೆ ಅಸಹ್ಯಪಡಬೇಡ,",
    "ತನ್ನ ಬಣ್ಣಿಸಬೇಡ, ಇದಿರ ಹಳಿಯಲು ಬೇಡ.",
    "ಇದೇ ಅಂತರಂಗಶುದ್ಧಿ, ಇದೇ ಬಹಿರಂಗಶುದ್ಧಿ,",
    "ಇದೇ ನಮ್ಮ ಕೂಡಲಸಂಗಮದೇವರನೊಲಿಸುವ ಪರಿ.",
]
BOOKS = [
    ("to-the-lighthouse", "To the Lighthouse", "Virginia Woolf", "en", LIGHTHOUSE, 14),
    ("moby-dick", "Moby-Dick; or, The Whale", "Herman Melville", "en", MOBY, 18),
    ("vachanagalu", "ವಚನಗಳು", "ಬಸವಣ್ಣ", "kn", VACHANA, 6),
]

CONTAINER = """<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles>
<rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"""
STYLE = "h1 { text-align: center } p { margin: 0; text-indent: 1.1em } h1 + p { text-indent: 0 }"


def page(language, title, body):
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n<!DOCTYPE html>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" '
        f'xml:lang="{language}"><head><title>{escape(title)}</title>'
        '<link rel="stylesheet" href="style.css"/></head>'
        f"<body>{body}</body></html>"
    )


def write(folder, name, title, author, language, paragraphs, chapters):
    files, spine, links = [], [], []
    for number in range(1, chapters + 1):
        heading = f"{number}" if language == "en" else f"ವಚನ {number}"
        # The same words in another order, so that the book has some length.
        turned = [paragraphs[(number + i) % len(paragraphs)] for i in range(len(paragraphs))]
        text = (paragraphs if number == 1 else turned) * 4
        words = "".join(f"<p>{escape(p)}</p>" for p in text)
        if number == 1 and language == "en":
            mark = '<a href="notes.xhtml#n1" epub:type="noteref">1</a>'
            words = words.replace("</p>", f"<sup>{mark}</sup></p>", 1)
        files.append((f"c{number}.xhtml", page(language, heading, f"<h1>{heading}</h1>{words}")))
        spine.append(f"c{number}")
        links.append(f'<li><a href="c{number}.xhtml">{heading}</a></li>')
    if language == "en":
        note = '<aside id="n1" epub:type="footnote"><p>A note, to see how notes look.</p></aside>'
        files.append(("notes.xhtml", page(language, "Notes", f"<h1>Notes</h1>{note}")))
        spine.append("notes")
        links.append('<li><a href="notes.xhtml">Notes</a></li>')
    contents = f'<nav epub:type="toc"><ol>{"".join(links)}</ol></nav>'
    items = "".join(
        f'<item id="{file[:-6]}" href="{file}" media-type="application/xhtml+xml"/>'
        for file, _ in files
    )
    refs = "".join(f'<itemref idref="{i}"/>' for i in spine)
    package = (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">'
        '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
        f'<dc:identifier id="id">kruthi-sample-{name}</dc:identifier>'
        f"<dc:title>{escape(title)}</dc:title><dc:creator>{escape(author)}</dc:creator>"
        f"<dc:language>{language}</dc:language></metadata><manifest>"
        '<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>'
        f'<item id="css" href="style.css" media-type="text/css"/>{items}</manifest>'
        f"<spine>{refs}</spine></package>"
    )
    with zipfile.ZipFile(folder / f"{name}.epub", "w", zipfile.ZIP_DEFLATED) as book:
        book.writestr("mimetype", "application/epub+zip", zipfile.ZIP_STORED)
        book.writestr("META-INF/container.xml", CONTAINER)
        book.writestr("book.opf", package)
        book.writestr("nav.xhtml", page(language, title, contents))
        book.writestr("style.css", STYLE)
        for file, text in files:
            book.writestr(file, text)


if __name__ == "__main__":
    target = Path(sys.argv[1])
    target.mkdir(parents=True, exist_ok=True)
    for sample in BOOKS:
        write(target, *sample)

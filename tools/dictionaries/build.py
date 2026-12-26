# /// script
# requires-python = ">=3.11"
# dependencies = ["pyyaml==6.0.4"]
# ///
"""Make the dictionaries that Kruthi can be given, from their sources.

    uv run tools/dictionaries/build.py kannada alar.yml OUT_FOLDER
    uv run tools/dictionaries/build.py english english-wordnet-2026-json.zip OUT_FOLDER

See README.md beside this file for where the sources come from. The same source always gives
the same file.
"""

import hashlib
import json
import sys
import zipfile
from pathlib import Path

import yaml

FORMAT = 1
# Sources are checked, so that a dictionary is only ever made from what was looked at.
SOURCES = {
    "kannada": "9242a255d166736b81eec1035fddcaa6f5a4af76fdaf33e53784ff2aba891294",
    "english": "126d271824ccfb57a991bbdfdf4d73b2662bda54b461a010b1aed83eb2a04597",
}
ABOUT = {
    "kannada": {
        "language": "kn",
        "name": "Alar",
        "credit": "From Alar, the Kannada dictionary by V. Krishna. Open Database License.",
        "licence": "https://opendatacommons.org/licenses/odbl/1-0/",
        "source": "https://github.com/alar-dict/data/tree/8651ccf8e92184ca17e234eeb6c947d8d52dd5c4",
        "changes": "Left out: identifiers, and entries without a definition.",
    },
    "english": {
        "language": "en",
        "name": "Open English WordNet",
        "credit": "From Open English WordNet 2026. CC BY 4.0.",
        "licence": "https://creativecommons.org/licenses/by/4.0/",
        "source": "https://github.com/globalwordnet/english-wordnet/releases/tag/2026-edition",
        "changes": "Only words, their forms and definitions. Left out: relations, examples and sounds.",
    },
}
KINDS = {"n": "noun", "v": "verb", "a": "adjective", "s": "adjective", "r": "adverb"}


def clean(text):
    """In one line, as lines and tabs divide the file."""
    return " ".join(str(text).split())


def kannada(source):
    words = []
    for entry in yaml.load(source.read_bytes(), Loader=yaml.CSafeLoader):
        for meaning in entry["defs"] or []:
            kind = clean(meaning["type"])
            # A few are slips of the pen, such as "v..".
            kind = kind if kind.replace(" ", "").isascii() and kind.replace(" ", "").isalpha() else ""
            words.append((clean(entry["entry"]), clean(entry["phone"]), kind, clean(meaning["entry"])))
    return words, []


def english(source):
    words, forms, definitions = [], [], {}
    with zipfile.ZipFile(source) as files:
        names = sorted(n for n in files.namelist() if n.endswith(".json"))
        entries = [n for n in names if "/entries-" in n]
        for name in names:
            if name not in entries and not name.endswith("/frames.json"):
                for key, synset in json.loads(files.read(name)).items():
                    definitions[key] = clean("; ".join(synset["definition"]))
        for name in entries:
            for word, by_kind in json.loads(files.read(name)).items():
                for kind, entry in by_kind.items():
                    forms += [(clean(form), clean(word)) for form in entry.get("form", [])]
                    # Kinds can have a number after them, for words that only look the same.
                    for sense in entry["sense"]:
                        words.append((clean(word), "", KINDS[kind[0]], definitions[sense["synset"]]))
    return words, sorted(set(forms))


def main():
    name, source, out = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
    if hashlib.sha256(source.read_bytes()).hexdigest() != SOURCES[name]:
        sys.exit(f"{source} is not the file this was made for. See README.md.")
    words, forms = {"kannada": kannada, "english": english}[name](source)
    words = [w for w in words if w[0] and w[3]]
    about = {"format": FORMAT, **ABOUT[name], "meanings": len(words)}
    parts = {
        "dictionary.json": json.dumps(about, ensure_ascii=False, indent=2) + "\n",
        "words.tsv": "".join("\t".join(w) + "\n" for w in words),
        "forms.tsv": "".join("\t".join(f) + "\n" for f in forms),
    }
    path = out / f"kruthi-{name}.dictionary"
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as file:
        for part, text in parts.items():
            info = zipfile.ZipInfo(part, (2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            file.writestr(info, text)
    print(f"{path}: {len(words)} meanings, {len(forms)} forms, {path.stat().st_size:,} bytes")


main()

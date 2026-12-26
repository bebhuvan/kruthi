# Dictionaries

Kruthi comes without a dictionary, as one would more than double its size. Someone who presses
Meaning is offered one. The browser fetches it, and the file is then chosen in Kruthi.

| File                        | Made from                                                                 | Licence   |
| --------------------------- | ------------------------------------------------------------------------- | --------- |
| `kruthi-kannada.dictionary` | [Alar](https://github.com/alar-dict/data), Kannada to English, by V. Krishna | ODbL 1.0  |
| `kruthi-english.dictionary` | [Open English WordNet 2026](https://github.com/globalwordnet/english-wordnet) | CC BY 4.0 |

The dictionaries keep the licences of their sources. They are not under the licence of Kruthi.

## Make them again

1. Get `alar.yml` at commit `8651ccf8e92184ca17e234eeb6c947d8d52dd5c4` of `alar-dict/data`, and the
   JSON archive of the release `2026-edition` of `globalwordnet/english-wordnet`. Keep both as they
   are. `build.py` checks that they are the files it was written for.
2. Run `uv run tools/dictionaries/build.py kannada alar.yml OUT` and
   `uv run tools/dictionaries/build.py english WORDNET.zip OUT`.
3. Put both files in the GitHub release `dictionaries`, which is where Kruthi looks for them.

## What is in a file

It is a zip file. Its name does not end in `.zip`, as some browsers would unpack it.

- `dictionary.json`: the `format` (1), the `language` (such as `kn`), the `name`, and the `credit`
  that is shown below every answer. The licence, the source and what was changed are there for people.
- `words.tsv`: a meaning on each line, as word, sound, kind and meaning, with tabs between them.
- `forms.tsv`: a form such as "ran", a tab, and the word it belongs to.

Anyone can make a dictionary for another language this way, but Kruthi so far looks up only words in
Kannada and in Latin letters.

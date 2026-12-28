#!/usr/bin/env python3
"""Build assets/keyboard/emoji.txt, the emoji of Portal's keyboard, from Unicode's data.

Put these files in one directory and pass it:
  emoji-test.txt   https://unicode.org/Public/emoji/16.0/emoji-test.txt
  en.xml           https://raw.githubusercontent.com/unicode-org/cldr/release-46/common/annotations/en.xml
  enDerived.xml    https://raw.githubusercontent.com/unicode-org/cldr/release-46/common/annotationsDerived/en.xml
"""
import argparse
import re
import xml.etree.ElementTree as ElementTree
from pathlib import Path

OUTPUT = Path(__file__).resolve().parents[1] / "assets/keyboard/emoji.txt"
MAX_BYTES = 130 * 1024
HEADER = ("# Emoji 16.0 (emoji-test.txt) and CLDR 46 English annotations. "
          "Copyright 1991-2024 Unicode, Inc. Unicode License v3, https://www.unicode.org/license.txt\n")
SKIN_TONE = re.compile("[\U0001f3fb-\U0001f3ff]")
VARIATION = "\ufe0f"


def annotations(directory):
    """Emoji (without variation selectors, as CLDR has them) -> search words."""
    words = {}
    for name in ("en.xml", "enDerived.xml"):
        for entry in ElementTree.parse(directory / name).iter("annotation"):
            if entry.get("type") != "tts":
                words[entry.get("cp").replace(VARIATION, "")] = entry.text.split("|")
    return words


def plain(emoji):
    return SKIN_TONE.sub("", emoji).replace(VARIATION, "")


def split_words(text):
    return re.findall(r"[^\s:,()“”|]+", text.lower())


def build(directory):
    words = annotations(directory)
    groups, toned = [], set()
    for line in (directory / "emoji-test.txt").read_text(encoding="utf-8").splitlines():
        if line.startswith("# group: "):
            groups.append((line[len("# group: "):], []))
        elif "; fully-qualified" in line:
            codes, comment = line.split(";")[0], line.split("# ", 1)[1]
            emoji = "".join(chr(int(code, 16)) for code in codes.split())
            if SKIN_TONE.search(emoji):
                toned.add(plain(emoji))
            else:
                groups[-1][1].append((emoji, comment.split(" ", 2)[2]))
    out = [HEADER]
    for group, entries in groups:
        # The Component group has no fully-qualified emoji.
        if not entries:
            continue
        out.append(f"# {group}\n")
        for emoji, name in entries:
            known = set(split_words(name))
            extra = []
            for word in split_words(" ".join(words.get(plain(emoji), ()))):
                if word not in known:
                    known.add(word)
                    extra.append(word)
            tones = "\t*" if plain(emoji) in toned else ""
            out.append(f"{emoji}\t{name}\t{' '.join(extra)}{tones}\n")
    return "".join(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sources", type=Path)
    text = build(parser.parse_args().sources).encode()
    if len(text) > MAX_BYTES:
        raise SystemExit(f"{len(text)} bytes is more than {MAX_BYTES}")
    OUTPUT.parent.mkdir(exist_ok=True)
    OUTPUT.write_bytes(text)
    print(f"{OUTPUT}: {len(text)} bytes")


if __name__ == "__main__":
    main()

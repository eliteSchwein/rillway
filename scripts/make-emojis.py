#!/usr/bin/env python3
"""Creates emojis/emojis.tsv from the data of Unicode.

Usage: make-emojis.py <emoji-test.txt> <annotations.json> <annotationsDerived.json>

The first file is from https://www.unicode.org/Public/emoji/latest/, the others are the English
ones of https://github.com/unicode-org/cldr-json. Every line has the emoji, its name, its
keywords, and its variants from light to dark skin, if there are any. Lines that begin with a
`#` start a category.
"""

import json
import re
import sys
from pathlib import Path

CATEGORIES = {
    "Smileys & Emotion": "Smileys & People",
    "People & Body": "Smileys & People",
    "Animals & Nature": "Animals & Nature",
    "Food & Drink": "Food & Drink",
    "Activities": "Activities",
    "Travel & Places": "Travel & Places",
    "Objects": "Objects",
    "Symbols": "Symbols",
    "Flags": "Flags",
}
TONES = [chr(tone) for tone in range(0x1F3FB, 0x1F400)]
TONE = re.compile(f"[{''.join(TONES)}]")
LINE = re.compile(r"^([0-9A-F ]+?)\s*; fully-qualified\s*# \S+ E[\d.]+ (.+)$")


def plain(emoji):
    """Without what differs between an emoji and its variants."""
    return TONE.sub("", emoji).replace("\ufe0f", "")


def keywords(paths):
    known = {}
    for path in paths:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
        (data,) = data.values()
        for emoji, entry in data["annotations"].items():
            known[emoji.replace("\ufe0f", "")] = entry.get("default", [])
    return known


def main():
    test, *annotations = sys.argv[1:]
    known = keywords(annotations)
    categories = {category: {} for category in CATEGORIES.values()}
    group = None
    for line in Path(test).read_text(encoding="utf-8").splitlines():
        if line.startswith("# group: "):
            group = CATEGORIES.get(line.removeprefix("# group: "))
        match = LINE.match(line)
        if not match or not group:
            continue
        emoji = "".join(chr(int(code, 16)) for code in match[1].split())
        tones = set(TONE.findall(emoji))
        emojis = categories[group]
        if not tones:
            words = known.get(plain(emoji), [])
            emojis[plain(emoji)] = [emoji, match[2], ", ".join(words), {}]
        # Pairs of people with different skins would be too many.
        elif len(tones) == 1 and plain(emoji) in emojis:
            emojis[plain(emoji)][3][tones.pop()] = emoji

    lines = []
    for category, emojis in categories.items():
        lines.append(f"# {category}")
        for emoji, name, words, variants in emojis.values():
            if variants and len(variants) != len(TONES):
                sys.exit(f"{name}: not all variants are known")
            toned = " ".join(variants[tone] for tone in TONES) if variants else ""
            lines.append("\t".join([emoji, name, words, toned]))
    target = Path(__file__).parent.parent / "emojis" / "emojis.tsv"
    target.write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()

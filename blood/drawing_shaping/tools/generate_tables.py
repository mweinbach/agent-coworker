#!/usr/bin/env python3
"""Writes the Unicode tables of blood/drawing_shaping.

The data comes from the sources of the Rust crates that crates/cowork-office uses, so
that both sides have the same version of Unicode for each property:

    unicode-bidi 0.3.18          classes and brackets for text direction
    unicode-linebreak 0.1.5      line breaking classes and the table of pairs
    unicode-segmentation 1.13.3  graphemes and words
    harfrust 0.15.0              everything that shaping uses

Run it from the root of the repository. It only reads the crates in the Cargo registry of
this computer, and needs no network:

    python3 -I blood/drawing_shaping/tools/generate_tables.py

With --check it changes nothing, and fails if a file would come out different.
"""

import glob
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(os.path.dirname(HERE), "src")
CARGO = os.environ.get("CARGO_HOME", os.path.expanduser("~/.cargo"))
MAX = 0x110000


def crate(name, *path):
    found = glob.glob(os.path.join(CARGO, "registry", "src", "*", name))
    if not found:
        sys.exit(f"{name} isn't in the Cargo registry; run `cargo fetch` first")
    with open(os.path.join(sorted(found)[0], *path), encoding="utf-8") as file:
        return file.read()


def strip_comments(text):
    text = re.sub(r"/\*.*?\*/", " ", text, flags=re.S)
    return re.sub(r"//[^\n]*", "", text)


def array(text, name):
    """The body of `static NAME: ... = [ ... ];`."""
    found = re.search(
        r"\b(?:static|const)\s+" + re.escape(name) + r"\s*:[^=]*=\s*&?\[(.*?)\]\s*;", text, re.S
    )
    if not found:
        sys.exit(f"no array {name}")
    return found.group(1)


def numbers(text, name):
    return [int(n, 0) for n in re.findall(r"-?(?:0x[0-9A-Fa-f]+|\d+)", array(text, name))]


# --- Writing Blood ---


def printable(values):
    out = []
    for value in values:
        char = chr(value + 35)
        out.append("\\\\" if char == "\\" else char)
    return 'b"' + "".join(out) + '"'


def hexadecimal(values):
    return 'b"' + "".join("\\x%02x" % value for value in values) + '"'


def number_rows(values, width=100):
    lines, line = [], "   "
    for value in values:
        text = f" {value},"
        if len(line) + len(text) > width:
            lines.append(line)
            line = "   "
        line += text
    if line.strip():
        lines.append(line)
    return "\n".join(lines)


def number_array(name, kind, values, doc=None):
    head = f"// {doc}\n" if doc else ""
    return f"{head}const {name}: [{kind}; {len(values)}] = [\n{number_rows(values)}\n]\n"


def ranges_of(values, start, default):
    out, at = [], start
    while at < len(values):
        value, end = values[at], at
        while end + 1 < len(values) and values[end + 1] == value:
            end += 1
        if value != default:
            out.append((at, end, value))
        at = end + 1
    return out


def trie(name, function, values, default, doc, palette=None, limit=0x20000):
    """A table in two steps. What comes after `limit` is a few ranges."""
    tail = ranges_of(values, limit, default)
    # Look for the block size that takes the least space.
    best = None
    for shift in range(3, 9):
        size = 1 << shift
        blocks, index = {}, []
        for at in range(0, limit, size):
            block = tuple(values[at : at + size])
            index.append(blocks.setdefault(block, len(blocks)))
        while len(index) > 1 and index[-1] == index[-2] and set(list(blocks)[index[-1]]) == {default}:
            index.pop()
        cost = len(blocks) * size + len(index) * (1 if len(blocks) <= 256 else 2)
        if best is None or cost < best[0]:
            best = (cost, shift, list(blocks), index)
    _, shift, blocks, index = best
    wide = max(values) > 91
    write = hexadecimal if wide else printable
    out = [f"const {name}_BLOCKS: [[u8; {1 << shift}]; {len(blocks)}] = [\n"]
    out += [f"    {write(block)},\n" for block in blocks]
    out.append("]\n")
    out.append(number_array(f"{name}_INDEX", "u8" if len(blocks) <= 256 else "u16", index))
    result = "u8"
    wrap = lambda value: value
    if palette is not None:
        kind, entries = palette
        out.append(number_array(f"{name}_VALUES", kind, entries))
        result = kind
        wrap = lambda value: f"{name}_VALUES[{value}]" if isinstance(value, str) else entries[value]
    offset = "" if wide else " - '#'"
    read = f"{name}_BLOCKS[{name}_INDEX[at >> {shift}].to_u64()][at & {(1 << shift) - 1}]{offset}"
    out.append(f"\n/// {doc}\n@inline\npriv fn {function}(c: u32) -> {result} {{\n")
    out.append(f"    if c < 0x{len(index) << shift:x} {{\n        let at: u64 = c.to_u64()\n")
    if palette is None:
        out.append(f"        return {read}\n    }}\n")
    else:
        out.append(f"        let slot: u8 = {read}\n")
        out.append(f"        return {name}_VALUES[slot.to_u64()]\n    }}\n")
    for low, high, value in tail:
        if low == high:
            out.append(f"    if c == 0x{low:x} {{ return {wrap(value)} }}\n")
        else:
            out.append(f"    if c >= 0x{low:x} && c <= 0x{high:x} {{ return {wrap(value)} }}\n")
    out.append(f"    {wrap(default)}\n}}\n\n")
    return "".join(out)


def constants(prefix, names, doc):
    out = [f"// {doc}\n"]
    out += [f"priv const {prefix}{name.upper()}: u8 = {at}\n" for at, name in enumerate(names)]
    return "".join(out) + "\n"


def header(what):
    return (
        f"// {what}\n"
        "// Generated by tools/generate_tables.py. Don't edit it by hand.\n\n"
        "namespace drawing_shaping\n\n"
    )


# --- Text direction, line breaks and segmentation ---


def rust_char(text):
    if text.startswith("\\u{"):
        return int(text[3:-1], 16)
    return ord({"\\n": "\n", "\\r": "\r", "\\t": "\t", "\\'": "'", "\\\\": "\\"}.get(text, text))


CHAR = r"'(\\u\{[0-9a-fA-F]+\}|\\.|[^'\\])'"


def fill(values, body, names):
    pattern = re.compile(r"\(\s*" + CHAR + r"\s*,\s*" + CHAR + r"\s*,\s*(\w+)\s*,?\s*\)")
    count = 0
    for low, high, name in pattern.findall(body):
        for at in range(rust_char(low), rust_char(high) + 1):
            values[at] = names[name]
        count += 1
    assert count == len(re.findall(r"\(\s*'", body)), "a row was missed"
    return values


def bidi():
    text = crate("unicode-bidi-0.3.18", "src", "char_data", "tables.rs")
    names = "AL AN B BN CS EN ES ET FSI L LRE LRI LRO NSM ON PDF PDI R RLE RLI RLO S WS".split()
    values = fill([names.index("L")] * MAX, array(text, "bidi_class_table"), {n: i for i, n in enumerate(names)})
    out = header("Unicode 16.0.0, from unicode-bidi 0.3.18: classes and brackets.")
    out += constants("BC_", names, "The classes of UAX #9.")
    out += trie("BIDI", "bidi_class", values, names.index("L"), "The class of a character in the bidirectional algorithm.")
    pairs = re.findall(r"\(\s*" + CHAR + r"\s*,\s*" + CHAR + r"\s*,\s*(None|Some\(\s*" + CHAR + r"\s*\))", array(text, "bidi_pairs_table"))
    brackets = []
    for opening, closing, kind, normal in pairs:
        one, two = rust_char(opening), rust_char(closing)
        skeleton = one if kind == "None" else rust_char(normal)
        brackets += [(one, skeleton, 1), (two, skeleton, 0)]
    brackets.sort()
    out += "// A bracket, the opening bracket that stands for its pair, and 1 if it opens.\n"
    out += f"const BRACKETS: [(u32, u32, u8); {len(brackets)}] = [\n"
    out += "".join(f"    (0x{a:x}, 0x{b:x}, {c}),\n" for a, b, c in brackets) + "]\n"
    return out


def line_breaks():
    text = crate("unicode-linebreak-0.1.5", "src", "tables.rs")
    shared = crate("unicode-linebreak-0.1.5", "src", "shared.rs")
    enum = re.search(r"pub enum BreakClass \{(.*?)\n\}", shared, re.S).group(1)
    names = re.findall(r"^\s*(\w+),", strip_comments(enum), re.M)
    short = {b: a for a, b in re.findall(r"(\w+) as (\w+)", re.search(r"use BreakClass::\{(.*?)\};", shared, re.S).group(1))}
    index = numbers(text, "BREAK_PROP_TRIE_INDEX")
    data = [names.index(short[n]) for n in re.findall(r"\b([A-Z][A-Za-z0-9]*)\b", array(text, "BREAK_PROP_TRIE_DATA"))]
    size = int(re.search(r"BREAK_PROP_TRIE_DATA:\s*\[BreakClass;\s*(\d+)\]", text).group(1))
    assert len(data) == size, (len(data), size)
    high = int(re.search(r"BREAK_PROP_TRIE_HIGH_START:\s*u32\s*=\s*(\d+)", text).group(1))
    unknown = names.index("Unknown")
    for line in ("BMP_SHIFT: u32 = 6", "SHIFT_1: u32 = 5 + SHIFT_2", "SHIFT_2: u32 = 5 + SHIFT_3", "SHIFT_3: u32 = 4"):
        assert line in shared, line

    def lookup(c):
        if c < 0x10000:
            return data[index[c >> 6] + (c & 63)]
        if c < high:
            i1 = index[(0x10000 >> 6) + (c >> 14) - 4]
            i2 = index[i1 + ((c >> 9) & 31)]
            at = i2 + ((c >> 4) & 31)
            return data[index[at] + (c & 15)]
        return unknown

    values = [lookup(c) for c in range(MAX)]
    pair = [int(n) for n in re.findall(r"\d+", array(text, "PAIR_TABLE"))]
    assert len(pair) == 53 * 44, len(pair)
    out = header("Unicode 15.0.0, from unicode-linebreak 0.1.5: line breaking.")
    out += "// The classes, in the order of the columns of the table of pairs.\n"
    out += f"priv const LB_ZWJ: u8 = {names.index('ZeroWidthJoiner')}\n"
    out += "// The end of the text is a class of its own, and so is the state at its start.\n"
    out += "priv const LB_EOT: u8 = 43\npriv const LB_SOT: u8 = 44\n\n"
    out += trie("LINE", "line_class", values, unknown, "The line breaking class of a character.")
    out += "// By state and class: the next state, 0x80 if a break is allowed there, and 0x40 if\n"
    out += "// the line has to end.\n"
    out += "priv const LINE_PAIRS: [[u8; 44]; 53] = [\n"
    out += "".join(f"    {hexadecimal(pair[at:at + 44])},\n" for at in range(0, len(pair), 44)) + "]\n"
    return out


def segmentation():
    text = crate("unicode-segmentation-1.13.3", "src", "tables.rs")

    def module(name):
        return re.search(r"pub mod " + name + r" \{(.*?)\n\}", text, re.S).group(1)

    derived = module("derived_property")
    graphemes = "Any CR LF Control L LV LVT T V Extend ZWJ SpacingMark Prepend Regional_Indicator Extended_Pictographic InCB_Consonant".split()
    ids = {"GC_" + n: i for i, n in enumerate(graphemes)}
    values = fill([0] * MAX, array(module("grapheme"), "grapheme_cat_table"), ids)
    # What the iterator doesn't take from the table.
    for at in range(0x7F):
        values[at] = 0 if at >= 0x20 else {10: 2, 13: 1}.get(at, 3)
    extend = set()
    for low, high in re.findall(r"\(\s*" + CHAR + r"\s*,\s*" + CHAR + r"\s*\)", array(derived, "InCB_Extend_table")):
        extend.update(range(rust_char(low), rust_char(high) + 1))
    body = re.search(r"pub fn is_incb_linker\(c: char\) -> bool \{(.*?)\n\}", text, re.S).group(1)
    linkers = {rust_char(c) for c in re.findall(CHAR, body)}
    for at in range(MAX):
        values[at] |= (0x10 if at in extend else 0) | (0x20 if at in linkers else 0)
    out = header("Unicode 17.0.0, from unicode-segmentation 1.13.3: graphemes and words.")
    out += constants("GC_", graphemes, "What a character is in a grapheme cluster (UAX #29).")
    out += "// Added to these if Indic_Conjunct_Break is Extend, or if it's a linker.\n"
    out += "priv const GC_INCB_EXTEND: u8 = 0x10\npriv const GC_INCB_LINKER: u8 = 0x20\n\n"
    out += trie("GRAPHEME", "grapheme_class", values, 0, "What a character is in a grapheme cluster, with the two bits.")

    words = "Any ALetter CR Double_Quote Extend ExtendNumLet Format Hebrew_Letter Katakana LF MidLetter MidNum MidNumLet Newline Numeric Regional_Indicator Single_Quote WSegSpace ZWJ".split()
    known = set(re.findall(r"\bWC_(\w+)", array(module("word"), "word_cat_table"))) | {"Any"}
    assert known == set(words), known ^ set(words)
    values = fill([0] * MAX, array(module("word"), "word_cat_table"), {"WC_" + n: i for i, n in enumerate(words)})
    emoji = fill([0] * MAX, array(module("emoji"), "emoji_cat_table"), {"EC_Any": 0, "EC_Extended_Pictographic": 1})
    values = [a | (b << 5) for a, b in zip(values, emoji)]
    out += constants("WC_", words, "What a character is in a word (UAX #29).")
    out += "// Added to these for Extended_Pictographic.\npriv const WC_EMOJI: u8 = 0x20\n\n"
    out += trie("WORD", "word_class", values, 0, "What a character is in a word, with the bit for emoji.")
    return out


# --- Shaping ---


def packtab(text, prefix):
    """The tables and functions that packtab wrote, as Python functions."""
    text = strip_comments(text)
    names = set(re.findall(r"static\s+(\w+)\s*:\s*\[(?:u8|u16|u32|i32|u64)", text))
    scope = {name: numbers(text, name) for name in names}
    scope[f"{prefix}_b4"] = lambda a, i: (a[0][a[1] + (i >> 1)] >> ((i & 1) << 2)) & 15
    scope[f"{prefix}_b2"] = lambda a, i: (a[0][a[1] + (i >> 2)] >> ((i & 3) << 1)) & 3
    scope[f"{prefix}_b1"] = lambda a, i: (a[0][a[1] + (i >> 3)] >> (i & 7)) & 1
    for name, body in re.findall(r"fn (\w+)\s*\(u: usize\)\s*->\s*\w+\s*\{(.*?\}\s*else\s*\{.*?\})\s*\}", text, re.S):
        body = re.sub(r"\bas\s+\w+", "", body)
        body = re.sub(r"&(\w+)\[(\d+)(?:usize)?\.\.\]", r"(\1, \2)", body)
        body = re.sub(r"&([a-z]\w*)\b", r"(\1, 0)", body)
        body = re.sub(r"(\d)usize", r"\1", body)
        found = re.fullmatch(r"\s*if (.*?)\{(.*)\}\s*else\s*\{(.*?)\}\s*", body, re.S)
        test, then, other = (" ".join(part.split()) for part in found.groups())
        scope[name] = eval(f"lambda u: ({then}) if ({test}) else ({other})", scope)
    return scope


HARFRUST = "harfrust-0.15.0"


def modified_classes(text):
    text = strip_comments(text)
    known = {}
    for name in ("combining_class", "modified_combining_class"):
        body = re.search(r"mod " + name + r" \{(.*?)\n\}", text, re.S).group(1)
        for key, value in re.findall(r"const (\w+): u8 = (\d+)", body):
            known[f"{name}::{key}"] = int(value)
    body = array(text, "MODIFIED_COMBINING_CLASS").strip()
    out = [known[e.strip()] if "::" in e else int(e) for e in body.split(",") if e.strip()]
    assert len(out) == 256
    return out


def ignorable(c):
    ranges = [
        (0xAD, 0xAD), (0x34F, 0x34F), (0x61C, 0x61C), (0x17B4, 0x17B5), (0x180B, 0x180F),
        (0x200B, 0x200F), (0x202A, 0x202E), (0x2060, 0x206F), (0xFE00, 0xFE0F), (0xFEFF, 0xFEFF),
        (0xFFF0, 0xFFF8), (0x1D173, 0x1D17A), (0xE0000, 0xE0FFF),
    ]
    return any(low <= c <= high for low, high in ranges)


def shaping():
    unicode_text = crate(HARFRUST, "src", "unicode", "mod.rs")
    ucd_text = crate(HARFRUST, "src", "unicode", "ucd_table.rs")
    ucd = packtab(ucd_text, "ucd")
    modified = modified_classes(unicode_text)
    out = header("Unicode 18.0.0, from harfrust 0.15.0: what shaping asks of a character.")

    # As `GlyphInfo::init_unicode_props` sets them.
    props = []
    for c in range(MAX):
        gc = ucd["ucd_gc"](c)
        value = gc
        if c >= 0x80:
            if ignorable(c):
                value |= 0x20
                if c == 0x200C:
                    value |= 0x200
                elif c == 0x200D:
                    value |= 0x100
                elif c in (0x180B, 0x180C, 0x180D, 0x180F, 0x34F) or 0xE0020 <= c <= 0xE007F:
                    value |= 0x40
            if gc in (10, 11, 12):
                ccc = {0x1A60: 254, 0x0FC6: 254, 0x0F39: 127}.get(c, modified[ucd["ucd_ccc"](c)])
                value |= 0x80 | (ccc << 8)
        props.append(value)
        if gc not in (10, 11, 12):
            assert ucd["ucd_ccc"](c) == 0
    entries = sorted(set(props))
    slots = {value: at for at, value in enumerate(entries)}
    out += trie("PROPS", "unicode_props", [slots[v] for v in props], slots[2],
                "The general category, and the flags and the combining class that a glyph keeps of its character.",
                palette=("u16", entries))

    names = re.findall(r"Script::(\w+)", array(strip_comments(ucd_text), "ucd_sc_map"))
    tags = dict(re.findall(r'const (\w+): Self = Self::from_bytes\(b"(\w{4})"\)', crate(HARFRUST, "src", "script.rs")))
    scripts = [ucd["ucd_sc"](c) for c in range(MAX)]
    used = sorted(set(scripts))
    # The most common first, only for a stable order.
    slots = {value: at for at, value in enumerate(used)}
    number = lambda tag: int.from_bytes(tag.encode(), "big")
    out += trie("SCRIPT", "script_of", [slots[v] for v in scripts], slots[names.index("UNKNOWN")],
                "The script of a character, as its ISO 15924 tag.",
                palette=("u32", [number(tags[names[v]]) for v in used]))
    out += "// Scripts by name, as their ISO 15924 tags.\n"
    out += "".join(f"priv const SCRIPT_{name}: u32 = 0x{number(tag):08x}\n" for name, tag in sorted(tags.items())) + "\n"

    mirrored = [(c, c + ucd["ucd_bmg"](c)) for c in range(MAX) if ucd["ucd_bmg"](c)]
    out += number_array("MIRROR_FROM", "u32", [a for a, _ in mirrored], "Characters with a mirror image, and that image.")
    out += number_array("MIRROR_TO", "u32", [b for _, b in mirrored]) + "\n"

    first, second = ucd["ucd_dm1_p0_map"], ucd["ucd_dm1_p2_map"]
    triple = re.compile(r"ENCODE3(?:_11_7_14)?\s*\(\s*(\w+)\s*,\s*(\w+)\s*,\s*(\w+)\s*\)")

    def triples(name):
        found = [tuple(int(n, 0) for n in row) for row in triple.findall(array(strip_comments(ucd_text), name))]
        assert len(found) == int(re.search(name + r"\s*:\s*\[\w+;\s*(\d+)\]", ucd_text).group(1))
        return found

    # The first two of each compose to the third, unless that is 0.
    pairs = triples("ucd_dm2_u32_map") + triples("ucd_dm2_u64_map")
    decomposed = []
    for c in range(MAX):
        i = ucd["ucd_dm"](c)
        if i == 0:
            continue
        i -= 1
        if i < len(first):
            decomposed.append((c, first[i], 0))
            continue
        i -= len(first)
        if i < len(second):
            decomposed.append((c, 0x20000 | second[i], 0))
            continue
        i -= len(second)
        decomposed.append((c, pairs[i][0], pairs[i][1]))
    composed = [row for row in pairs if row[2]]
    composed.sort()
    out += number_array("DECOMPOSE_FROM", "u32", [r[0] for r in decomposed], "Characters that decompose, without Hangul: the first part, and the second one or 0.")
    out += number_array("DECOMPOSE_FIRST", "u32", [r[1] for r in decomposed])
    out += number_array("DECOMPOSE_SECOND", "u32", [r[2] for r in decomposed]) + "\n"
    out += number_array("COMPOSE_PAIR", "u64", [(a << 21) | b for a, b, _ in composed], "Two characters that compose, as first << 21 | second, and what they become.")
    out += number_array("COMPOSE_TO", "u32", [r[2] for r in composed]) + "\n"

    emoji = packtab(crate(HARFRUST, "src", "unicode", "emoji_table.rs"), "emoji")
    pictures = [emoji["emoji_is_extended_pictographic_u8"](c) for c in range(MAX)]
    spans = ranges_of(pictures, 0, 0)
    out += number_array("PICTOGRAPHIC_FROM", "u32", [r[0] for r in spans], "Ranges of Extended_Pictographic.")
    out += number_array("PICTOGRAPHIC_TO", "u32", [r[1] for r in spans])
    return out


def arabic():
    text = crate(HARFRUST, "src", "ot", "shaper", "arabic_table.rs")
    joining = packtab(text, "arabic_joining")
    text = strip_comments(text)
    out = header("Unicode 18.0.0, from harfrust 0.15.0: Arabic letters, and fonts whose tables are known to be wrong.")
    values = [joining["arabic_joining_joining_type_u8"](c) for c in range(MAX)]
    out += trie("JOINING", "joining_type", values, 7,
                "How a character joins its neighbours: 0 not, 1 left, 2 right, 3 both, 4 like alaph, 5 like dalath, 6 passed\n/// over, 7 as its category says.")

    def rows(name, width):
        body = re.search(r"const " + name + r"\b.*?=\s*&\[(.*?)\n\];", text, re.S).group(1)
        found = [int(n, 16) for n in re.findall(r"0x[0-9A-Fa-f]+", body)]
        assert len(found) % width == 0
        return [found[at:at + width] for at in range(0, len(found), width)]

    forms = rows("SHAPING_TABLE", 5)
    out += "// A letter, and its forms at the start, in the middle, at the end and alone, or 0.\n"
    out += f"priv const ARABIC_FORMS: [[u16; 5]; {len(forms)}] = [\n"
    out += "".join("    [" + ", ".join(f"0x{n:x}" for n in row) + "],\n" for row in forms) + "]\n\n"
    three = [row for row in rows("LIGATURE_3_TABLE", 4)]
    two = [[a, b, 0, c] for a, b, c in rows("LIGATURE_TABLE", 3)]
    marks = [[a, b, 0, c] for a, b, c in rows("LIGATURE_MARK_TABLE", 3)]
    for name, table, doc in (("THREE", three, "Three letters"), ("TWO", two, "Two letters"), ("MARKS", marks, "Two marks")):
        out += f"// {doc} that become one. The third is 0 if there are two.\n"
        out += f"priv const ARABIC_{name}: [[u16; 4]; {len(table)}] = [\n"
        out += "".join("    [" + ", ".join(f"0x{n:x}" for n in row) + "],\n" for row in table) + "]\n\n"

    fallback = strip_comments(crate(HARFRUST, "src", "ot", "shaper", "arabic_fallback.rs"))
    for name in ("INIT_MAPPINGS", "MEDI_MAPPINGS", "FINA_MAPPINGS", "LAM_ALEF_LIGATURES", "SHADDA_LIGATURES"):
        body = re.search(r"const WIN1256_" + name + r"\b.*?=\s*&\[(.*?)\];", fallback, re.S).group(1)
        found = [int(n) for n in re.findall(r"\d+", body)]
        width = 2 if "MAPPINGS" in name else 3
        short = name.split("_MAPPINGS")[0].replace("_LIGATURES", "")
        table = [found[at:at + width] for at in range(0, len(found), width)]
        out += "// Glyphs of old fonts for Windows-1256, and what they become.\n"
        out += f"priv const WIN1256_{short}: [[u16; {width}]; {len(table)}] = [\n"
        out += "".join("    [" + ", ".join(str(n) for n in row) + "],\n" for row in table) + "]\n\n"

    body = re.search(r"fn is_gdef_blocklisted.*?\n\}", strip_comments(crate(HARFRUST, "src", "ot", "mod.rs")), re.S).group(0)
    wrong = [[int(n.replace("_", "")) for n in row] for row in re.findall(r"encode3\((\d+),\s*([\d_]+),\s*([\d_]+)\)", body)]
    assert len(wrong) == body.count("encode3(") - 1
    out += "// Fonts whose GDEF is wrong, by the lengths of GDEF, GSUB and GPOS.\n"
    out += f"priv const WRONG_GDEF: [[u32; 3]; {len(wrong)}] = [\n"
    out += "".join("    [" + ", ".join(str(n) for n in row) + "],\n" for row in wrong) + "]\n"
    return out


def aat():
    text = strip_comments(crate(HARFRUST, "src", "aat", "layout.rs"))
    known = {name: int(value, 0) for name, value in re.findall(r"pub const (FEATURE_\w+): \w+ = (0x\w+|\d+);", text)}
    body = text[text.index("feature_mappings"):]
    body = body[:body.index("];")]
    rows = []
    for tag, *values in re.findall(r'FeatureMapping::new\(\s*b"(\w{4})",\s*(\w+),\s*(\w+),\s*(\w+),?\s*\)', body):
        values = [int(v) if v.isdigit() else known[v] for v in values]
        rows.append([int.from_bytes(tag.encode(), "big")] + values)
    assert len(rows) == body.count("FeatureMapping::new(")
    lines = "".join("    [0x%08x, %d, %d, %d],\n" % tuple(row) for row in rows)
    return header("Features of OpenType in the words of Apple's tables, from the crate `harfrust` 0.15.0.") + (
        "\n/// The tag, the type of the feature, and the settings that turn it on and off.\n"
        "priv const AAT_FEATURES: [[u32; 4]; %d] = [\n%s]\n" % (len(rows), lines))


# --- Scripts that are shaped by syllable ---


def braces(text, at):
    """What stands in the braces that open at or after `at`."""
    at = text.index("{", at)
    depth, end = 1, at + 1
    while depth:
        depth += {"{": 1, "}": -1}.get(text[end], 0)
        end += 1
    return text[at + 1:end - 1], end


def match_arms(text):
    arms, at = {}, 0
    while found := re.compile(r"(\d+) => ").search(text, at):
        arms[int(found.group(1))], at = braces(text, found.end())
        if text[found.end():].startswith("match (act)"):
            arms[int(found.group(1))] = match_arms(arms[int(found.group(1))])
    return arms


# What an action of a machine does. The end is where the syllable ends.
NOTHING, END_AFTER, FOUND_AFTER, FOUND_BEFORE, FOUND_LAST, END_AFTER_AS, FOUND_AS = range(7)


def machine(name, module):
    """A state machine of Ragel: the next state and an action, for every state and class of characters."""
    text = strip_comments(crate(HARFRUST, "src", "ot", "shaper", module))
    read = lambda what: numbers(text, f"_{name}_syllable_machine_{what}")
    kinds = re.findall(r"\b[A-Z]\w+", re.search(r"enum SyllableType \{(.*?)\}", text, re.S).group(1))
    targets, actions, at_end = read("cond_targs"), read("cond_actions"), read("eof_trans")
    start = int(re.search(name + r"_syllable_machine_start: i32 = (\d+)", text).group(1))
    assert [at for at, n in enumerate(read("from_state_actions")) if n] == [start]
    where = text.index("_syllable_machine_cond_targs[(_trans) as usize]) as i32")
    arms = match_arms(braces(text, text.index("match (", where))[0])
    kind_in = lambda body: kinds.index(re.search(r"SyllableType::(\w+)", body).group(1))
    as_kind = next({act: kind_in(body) for act, body in arm.items()} for arm in arms.values() if isinstance(arm, dict))

    def meaning(number):
        if name == "khmer":
            lists = read("actions")
            run = lists[number + 1:number + 1 + lists[number]]
        else:
            run = [number] if number else []
        parts = [arms[n] for n in run]
        if not parts:
            return NOTHING, 0
        if isinstance(parts[0], dict):
            return FOUND_AS, 0
        body = " ".join(parts)
        act = re.search(r"act = (\d+)", body)
        if act:
            assert "te = p + 1" in body and "SyllableType" not in body
            return END_AFTER_AS, as_kind[int(act.group(1))]
        if "SyllableType" not in body:
            assert "te = p + 1" in body
            return END_AFTER, 0
        what = FOUND_AFTER if "te = p + 1" in body else FOUND_BEFORE if "te = p;" in body else FOUND_LAST
        return what, kind_in(body)

    if name == "khmer":
        offsets, keys, index = read("key_offsets"), read("trans_keys"), read("index_offsets")
        singles, ranges = read("single_lengths"), read("range_lengths")

        def step(state, category):
            at, trans = offsets[state], index[state]
            for key in keys[at:at + singles[state]]:
                if key == category:
                    return trans
                trans += 1
            at += singles[state]
            for low in range(at, at + 2 * ranges[state], 2):
                if keys[low] <= category <= keys[low + 1]:
                    return trans
                trans += 1
            return trans
    else:
        low = int(re.search(r"as i32\s*-\s*(\d+)\)\s*as usize", text).group(1))
        classes, keys = read("char_class"), read("trans_keys")
        index, indices, defaults = read("index_offsets"), read("indices"), read("index_defaults")

        def step(state, category):
            if not low <= category <= (57 if low else 56):
                return defaults[state]
            char = classes[category - low]
            if not keys[2 * state] <= char <= keys[2 * state + 1]:
                return defaults[state]
            return indices[index[state] + char - keys[2 * state]]

    # Only the states that can be reached, the first one first.
    states, rows = [start], []
    for state in states:
        assert at_end[state] > 0
        row = [step(state, category) for category in range(58)] + [at_end[state] - 1]
        for target in map(targets.__getitem__, row):
            if target not in states:
                states.append(target)
        rows.append([(states.index(targets[t]),) + meaning(actions[t]) for t in row])
    columns = list(zip(*rows))
    unique = list(dict.fromkeys(columns))
    return [unique.index(column) for column in columns], list(zip(*unique)), kinds.index(
        next(kind for kind in kinds if kind.startswith("Broken")))


def machines():
    out = "// How a text is taken apart into syllables. A step is the next state, with what happens above it (0x700) and the kind of\n"
    out += "// the syllable above that. The last class is the end of the text.\n"
    classes, steps, places = [], [], []
    for name, module in (("indic", "indic_machine.rs"), ("khmer", "khmer_machine.rs"),
                         ("myanmar", "myanmar_machine.rs"), ("use", "use_machine.rs")):
        columns, rows, broken = machine(name, module)
        places.append((name, len(classes), len(steps), len(rows[0]), broken))
        classes += columns
        steps += [state | what << 8 | kind << 11 for row in rows for state, what, kind in row]
    palette = sorted(set(steps))
    assert len(palette) <= 256
    out += number_array("MACHINE_CLASSES", "u8", classes)
    out += number_array("MACHINE_STEPS", "u16", palette)
    out += number_array("MACHINE_TABLE", "u8", [palette.index(step) for step in steps]) + "\n"
    for name, at, table, width, broken in places:
        name = {"use": "universal"}.get(name, name).upper()
        out += f"priv const {name}_MACHINE: SyllableMachine = SyllableMachine {{ classes: {at}, table: {table}, width: {width}, broken: {broken} }}\n"
    return out + "\n"


def vowels():
    """Two characters that look like another one, with the script that they are kept apart in."""
    text = strip_comments(crate(HARFRUST, "src", "ot", "shaper", "vowel_constraints.rs"))
    rows, names = [], re.findall(r"Script::([A-Z]+)\)", text)
    assert len(names) == 16
    for name in names:
        body, _ = braces(text, text.index("Some(Script::" + name + ")"))
        if "match cur_glyph(buffer, 0)" not in body:
            (first, second), = re.findall(r"if (0x\w+) == cur_glyph\(buffer, 0\) && (0x\w+) == cur_glyph\(buffer, 1\)", body)
            rows.append((name, int(first, 16), int(second, 16)))
            continue
        body, _ = braces(body, body.index("match cur_glyph(buffer, 0)"))
        for arm in re.finditer(r"((?:0x\w+[\s|]*)+)=>\s*(?=match|\{\s*matched = 0|\{\s*if)", body):
            firsts = [int(n, 16) for n in re.findall(r"0x\w+", arm.group(1))]
            rest = body[arm.end():]
            if rest.startswith("match"):
                inner, _ = braces(rest, 0)
                seconds = [int(n, 16) for n in re.findall(r"0x\w+", inner[:inner.index("=>")])]
            else:
                inner, _ = braces(rest, 0)
                if "next_glyph" in inner:
                    continue
                seconds = [int(n, 16) for n in re.findall(r"matched = (0x\w+) == cur_glyph\(buffer, 1\)", inner)]
            assert seconds
            rows += [(name, first, second) for first in firsts for second in seconds]
    out = "// The script, a vowel, and what would make it look like another vowel, so that a circle is shown between them.\n"
    out += f"priv const VOWEL_PAIRS: [[u32; 3]; {len(rows)}] = [\n"
    return out + "".join(f"    [SCRIPT_{name}, 0x{a:x}, 0x{b:x}],\n" for name, a, b in rows) + "]\n"


def syllables():
    out = header("Unicode 18.0.0, from harfrust 0.15.0: what the letters of a syllable are.")
    text = crate(HARFRUST, "src", "ot", "shaper", "indic_table.rs")
    indic = packtab(text, "indic")
    known = {name: int(n) for name, n in re.findall(
        r"pub const ((?:OT|POS)_\w+): u8 = (\d+)", crate(HARFRUST, "src", "ot", "shaper", "indic.rs"))}
    short = {name: known[full] for full, name in re.findall(r"use (\w+)\s+as (_\w+);", strip_comments(text))}
    pairs = re.findall(r"indic_combine_categories\((\w+),\s*(\w+)\)", array(strip_comments(text), "indic_values"))
    kinds = [short[a] | short[b] << 8 for a, b in pairs]
    assert len(kinds) == int(re.search(r"indic_values: \[u16; (\d+)\]", text).group(1))
    values = [indic["indic_get_categories_index"](c) for c in range(MAX)]
    palette = sorted(set(kinds))
    out += trie("INDIC", "indic_kind", [palette.index(kinds[v]) for v in values], palette.index(kinds[37]),
                "What a character is for the Indic scripts, Khmer and Myanmar, with its place in the high byte.",
                ("u16", palette))
    text = strip_comments(crate(HARFRUST, "src", "ot", "shaper", "use_table.rs"))
    for name, n in re.findall(r"^    pub const (\w+): u8 = (\d+)", crate(HARFRUST, "src", "ot", "shaper", "use_.rs"), re.M):
        text = re.sub(r"\b" + name + r"\b", n, text)
    universal = packtab(text, "use")
    out += trie("UNIVERSAL", "universal_kind", [universal["use_get_category"](c) for c in range(MAX)], 0,
                "What a character is for the universal engine.")
    return out + machines() + vowels()


def main():
    files = {
        "bidi_tables.blood": bidi(),
        "line_tables.blood": line_breaks(),
        "segment_tables.blood": segmentation(),
        "unicode_tables.blood": shaping(),
        "arabic_tables.blood": arabic(),
        "aat_tables.blood": aat(),
        "syllable_tables.blood": syllables(),
    }
    changed = []
    for name, text in files.items():
        text = text.rstrip("\n") + "\n"
        path = os.path.join(SRC, name)
        old = open(path, encoding="utf-8").read() if os.path.exists(path) else None
        if old == text:
            continue
        changed.append(name)
        if "--check" not in sys.argv:
            with open(path, "w", encoding="utf-8") as file:
                file.write(text)
    print("different: " + ", ".join(changed) if changed else "all tables are up to date")
    if changed and "--check" in sys.argv:
        sys.exit(1)


main()

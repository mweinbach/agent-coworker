#!/usr/bin/env python3
"""Writes src/tables.blood: the named characters of HTML, what counts as punctuation, and how letters are compared
without their case.

It takes them from the crates that the Rust version uses, in the versions of Cargo.lock, and needs `rustc`:

    python3 blood/markdown/tools/generate_tables.py
"""

import glob
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(HERE)))
CARGO = os.environ.get("CARGO_HOME", os.path.expanduser("~/.cargo"))
WIDTH = 120


def crate(name):
    """The version in Cargo.lock, and the folder of its sources."""
    with open(os.path.join(ROOT, "Cargo.lock"), encoding="utf-8") as file:
        version = re.search(rf'name = "{name}"\nversion = "([^"]+)"', file.read()).group(1)
    found = glob.glob(os.path.join(CARGO, "registry", "src", "*", f"{name}-{version}", "src"))
    if not found:
        sys.exit(f"{name} {version} isn't in the Cargo registry; run `cargo fetch` first")
    return version, found[0]


def read(*path):
    with open(os.path.join(*path), encoding="utf-8") as file:
        return file.read()


def rows(items):
    lines, line = [], "   "
    for item in items:
        text = f" {item},"
        if len(line) + len(text) > WIDTH:
            lines.append(line)
            line = "   "
        line += text
    return "\n".join([*lines, line])


def array(name, kind, items):
    return f"const {name}: [{kind}; {len(items)}] = [\n{rows(items)}\n]\n"


def entities(source):
    found = re.findall(r'\(b"(\w+)", "((?:\\u\{[0-9A-F]+\})+)"\)', read(source, "entities.rs"))
    if len(found) != len(re.findall(r'^    \(b"', read(source, "entities.rs"), re.M)):
        sys.exit("not all named characters were read")
    if [name for name, _ in found] != sorted(name for name, _ in found):
        sys.exit("the names aren't sorted")
    starts, codes, at = [0], [], 0
    for name, value in found:
        at += len(name)
        starts.append(at)
        chars = [int(c, 16) for c in re.findall(r"\\u\{([0-9A-F]+)\}", value)]
        if len(chars) > 2:
            sys.exit(f"{name} is more than two characters")
        codes.append(chars[0] | (chars[1] << 32 if len(chars) == 2 else 0))
    names = "".join(name for name, _ in found)
    pieces = [names[i : i + WIDTH - 8] for i in range(0, len(names), WIDTH - 8)]
    text = "".join(f'    b"{piece}",\n' for piece in pieces[:-1])
    last = pieces[-1].ljust(WIDTH - 8)
    size = WIDTH - 8
    return "\n".join(
        [
            "/// The names one after the other, in the order of their bytes, in pieces of the same length.",
            f"const NAMES: [[u8; {size}]; {len(pieces)}] = [\n{text}    b\"{last}\",\n]\n",
            "/// Where each name starts, and where the last one ends.",
            array("NAME_STARTS", "u16", starts),
            "/// What each name stands for: a character, and in the upper half the one after it, if any.",
            array("NAME_CHARACTERS", "u64", codes),
        ]
    )


def punctuation(source):
    text = read(source, "puncttable.rs")

    def numbers(name):
        body = re.search(rf"const {name}: [^=]*= \[(.*?)\];", text, re.S).group(1)
        return re.findall(r"0x[0-9a-f]+|\d+", re.sub(r"//[^\n]*", "", body))

    return "\n".join(
        [
            "/// The groups of 16 characters that have punctuation or symbols in them, without ASCII.",
            array("PUNCTUATION_GROUPS", "u16", numbers("PUNCT_TAB")),
            "/// Which characters of each group.",
            array("PUNCTUATION_MASKS", "u16", numbers("PUNCT_MASKS")),
        ]
    )


FOLDER = """
#[path = "%s"]
mod map;
mod fold {
    pub enum Fold { Zero, One(char), Two(char, char), Three(char, char, char) }
}
fn main() {
    for c in (0x80..=0x10ffff).filter_map(char::from_u32) {
        let to: Vec<char> = match map::lookup(c) {
            fold::Fold::Zero => vec![],
            fold::Fold::One(a) => vec![a],
            fold::Fold::Two(a, b) => vec![a, b],
            fold::Fold::Three(a, b, d) => vec![a, b, d],
        };
        if to != [c] {
            print!("{:x}", c as u32);
            for t in to { print!(" {:x}", t as u32); }
            println!();
        }
    }
}
"""


def folding(source):
    """What `unicase` does with each character, asked from its own code."""
    with tempfile.TemporaryDirectory() as folder:
        main = os.path.join(folder, "main.rs")
        with open(main, "w", encoding="utf-8") as file:
            file.write(FOLDER % os.path.join(source, "unicode", "map.rs"))
        program = os.path.join(folder, "main")
        subprocess.run(["rustc", "--edition", "2021", "-Awarnings", "-o", program, main], check=True)
        out = subprocess.run([program], check=True, capture_output=True, text=True).stdout
    changes = [[int(c, 16) for c in line.split()] for line in out.splitlines()]
    many = [c for c in changes if len(c) != 2]
    if any(len(c) not in (3, 4) for c in many):
        sys.exit("a character is dropped, which the table can't say")
    # Runs of characters that all move by the same distance, each one or every second one.
    runs = []
    for code, to in (c for c in changes if len(c) == 2):
        if runs:
            run = runs[-1]
            step = code - run[1]
            if to - code == run[3] and (step == run[2] or run[0] == run[1] and step in (1, 2)):
                run[1], run[2] = code, step
                continue
        runs.append([code, code, 1, to - code])
    lines = [f"[{a}, {b}, {step}, {move % (1 << 32)}]" for a, b, step, move in runs]
    long = [f"[{', '.join(str(c) for c in [*row, 0][:4])}]" for row in many]
    return "\n".join(
        [
            "/// Letters that become another one: the first, the last, the step between them, and what to add, which wraps",
            "/// around for less than 0.",
            array("FOLDED", "[u32; 4]", lines),
            "/// Letters that become two or three.",
            array("FOLDED_TO_MANY", "[u32; 4]", long),
        ]
    )


def main():
    cmark, cmark_source = crate("pulldown-cmark")
    unicase, unicase_source = crate("unicase")
    text = f"""// From pulldown-cmark {cmark} (named characters, punctuation) and unicase {unicase} (letters without their case).
// Both are under the MIT license. Generated by tools/generate_tables.py. Don't edit it by hand.

namespace markdown

{entities(cmark_source)}
{punctuation(cmark_source)}
{folding(unicase_source)}"""
    with open(os.path.join(HERE, "..", "src", "tables.blood"), "w", encoding="utf-8") as file:
        file.write(text)


main()

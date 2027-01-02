#!/usr/bin/env python3
"""Runs the scripting guide of a skill from top to bottom, as a model does that follows it.

    scripts/run_skill_scripts.py [--keep FOLDER] [--fixtures] presentations documents spreadsheets pdfs

In skills/SKILL/references/scripting.md, these are run in order, in an empty folder:

- a Python block whose first line is `# NAME.py` is saved under that name,
- `cp SKILL/...` and `python3 ...` lines,
- lines that call a tool, such as `slides_read {"file": "results.pptx"}`.

OFFICE_RUN names a built `office_run`. Without it, one is built first. Scripts `with_*.py` use libraries. They run with the Python
that LIBRARY_PYTHON names, and without it are left out together with the calls that need their files.

--check needs no tools: it runs only the scripts, with the data from test/fixtures/skill-scripts, and compares what they write.
--keep leaves all files in FOLDER/SKILL. --fixtures puts the JSON files into test/fixtures/skill-scripts, where the tests in
test/skill-scripts.test.ts and blood/ compare them.
"""

import argparse
import json
import os
import pathlib
import re
import shlex
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "test" / "fixtures" / "skill-scripts"
CALL = re.compile(r"^((?:slides|doc|sheet|pdf)_\w+|office_to_pdf) (\{.*\})$")


def steps(page):
    """(kind, text) in the order of the page."""
    block = None
    for line in page.read_text(encoding="utf-8").splitlines():
        bare = line.strip()
        if bare.startswith("```"):
            if block and block[0].startswith("# ") and block[0].endswith(".py"):
                yield "block", "\n".join(block) + "\n"
            block = [] if block is None else None
        elif block is not None:
            block.append(line)
            if bare.startswith(("cp SKILL/", "python3 ")):
                yield bare.split()[0], bare
            elif CALL.match(bare):
                yield "tool", bare


def run_page(skill, work, tool, library):
    """Without a tool, only the scripts run."""
    env = {**os.environ, "OFFICE_RUN_PLAIN": "1", "PYTHONUTF8": "1", "PYTHONDONTWRITEBYTECODE": "1"}
    folder = ROOT / "skills" / skill
    count = {"block": 0, "cp": 0, "python3": 0, "tool": 0}
    missing = set()
    for kind, text in steps(folder / "references" / "scripting.md"):
        if kind == "block":
            (work / text.split("\n", 1)[0][2:]).write_text(text, encoding="utf-8")
        elif kind == "cp":
            _, source, target = shlex.split(text)
            (work / target).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(folder / source.removeprefix("SKILL/"), work / target)
        elif kind == "python3":
            words = [str(folder / word.removeprefix("SKILL/")) if word.startswith("SKILL/") else word for word in shlex.split(text)[1:]]
            python = sys.executable
            if pathlib.Path(words[0]).name.startswith("with_"):
                python = library
                if not library:
                    missing.add(words[words.index("--output") + 1] if "--output" in words else words[words.index("--folder") + 1])
                    continue
            done = subprocess.run([python, *words], cwd=work, env=env, capture_output=True, text=True, encoding="utf-8")
            if done.returncode or done.stderr:
                raise SystemExit(f"{text}\n{done.stdout}{done.stderr}")
            if tool:
                print(f"  {text}\n    {done.stdout.strip().replace(chr(10), chr(10) + '    ')}")
        elif tool:
            name, arguments = CALL.match(text).groups()
            if any(one in arguments for one in missing):
                continue
            done = subprocess.run([tool, name, arguments], cwd=work, env=env, capture_output=True, text=True, encoding="utf-8")
            said = done.stdout + done.stderr
            if done.returncode or '"issues":[{' in said or "should be fixed" in said:
                raise SystemExit(f"{text}\n{said[-3000:]}")
        count[kind] += 1
    print(f"{skill}: {count['block']} blocks, {count['python3']} scripts, and {count['tool'] if tool else 'no'} calls work.")


def check(skill, work):
    """What the scripts write has to be what the tests of the tools take as their input."""
    kept = FIXTURES / skill
    for file in kept.rglob("*.data.json"):
        shutil.copy(file, work)
    run_page(skill, work, None, None)
    read = lambda file: json.loads(file.read_text(encoding="utf-8"))
    names = {str(file.relative_to(folder)) for folder in (kept, work) for file in folder.rglob("*.json")}
    wrong = [name for name in sorted(names) if not (kept / name).exists() or not (work / name).exists() or read(kept / name) != read(work / name)]
    if wrong:
        raise SystemExit(f"{skill}: {', '.join(wrong)} differ from test/fixtures/skill-scripts. Run scripts/run_skill_scripts.py --fixtures {skill}.")


def main():
    parser = argparse.ArgumentParser(description="Runs the scripting guides of the skills.")
    parser.add_argument("skills", nargs="+")
    parser.add_argument("--keep")
    parser.add_argument("--fixtures", action="store_true")
    parser.add_argument("--check", action="store_true")
    given = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        if given.check:
            for skill in given.skills:
                work = pathlib.Path(folder) / skill
                work.mkdir()
                check(skill, work)
            return
        tool = os.environ.get("OFFICE_RUN")
        if not tool:
            tool = str(pathlib.Path(folder) / "office-run")
            subprocess.run(["blood", "build", "office_run.main", "-o", tool], cwd=ROOT / "blood", check=True)
        for skill in given.skills:
            work = pathlib.Path(given.keep or folder).resolve() / skill
            work.mkdir(parents=True)
            run_page(skill, work, str(pathlib.Path(tool).resolve()), os.environ.get("LIBRARY_PYTHON"))
            if given.fixtures:
                shutil.rmtree(FIXTURES / skill, ignore_errors=True)
                for file in sorted(work.rglob("*")):
                    if file.suffix == ".json" or file.name.endswith(".data.txt"):
                        target = FIXTURES / skill / file.relative_to(work)
                        target.parent.mkdir(parents=True, exist_ok=True)
                        target.write_text(json.dumps(json.loads(file.read_text(encoding="utf-8")), ensure_ascii=False, indent=1) + "\n" if file.suffix == ".json" else file.read_text(encoding="utf-8"), encoding="utf-8")


if __name__ == "__main__":
    main()

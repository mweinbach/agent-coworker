#!/usr/bin/env bash
# Builds the finished examples in skills/*/templates from their scripts: first the arguments of the tool that makes the
# file (NAME.tool.json), then the file itself. Run it after a change to a script, a content file, or the Office tools, look
# at the pages, and then run blood/builtin_files/embed.sh.
#
#     scripts/build_skill_templates.sh [NAME ...]
#
# OFFICE_RUN can name a built `office_run`. Without it, one is built first.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root="$PWD"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

run="${OFFICE_RUN:-}"
if [ -z "$run" ]; then
  run="$work/office-run"
  (cd blood && blood build office_run.main -o "$run")
fi
# Only the fonts that come with Cowork count, so that the files are the same on every computer.
export OFFICE_RUN_PLAIN=1

wanted() { [ "$#" -eq 1 ] || [[ " ${*:2} " == *" $1 "* ]]; }

# build SKILL TOOL EXTENSION NAME ...
build() {
  local dir="$root/skills/$1/templates" tool="$2" extension="$3" name
  shift 3
  for name in "$@"; do
    python3 -B "$dir/$name.py" --output "$work/$name.tool.json" >/dev/null
    (cd "$work" && "$run" "$tool" "{\"json_file\":\"$name.tool.json\",\"output\":\"$name.$extension\"}" >"$name.txt") || { cat "$work/$name.txt"; exit 1; }
    # A note about a text that does not fit, or an error in a cell, is a fault of the template.
    if grep -q '"issues":\[{\|should be fixed' "$work/$name.txt"; then cat "$work/$name.txt"; exit 1; fi
    mv "$work/$name.tool.json" "$work/$name.$extension" "$dir/"
    echo "${dir#"$root/skills/"}/$name.$extension" | sed "s|^|skills/|"
  done
}

pick() { for name in "${all[@]}"; do if wanted "$name" "$@"; then names+=("$name"); fi; done; }

names=(); all=(results_update pitch project_plan research_report); pick "$@"
[ "${#names[@]}" -eq 0 ] || build presentations slides_create pptx "${names[@]}"
names=(); all=(report memo proposal); pick "$@"
[ "${#names[@]}" -eq 0 ] || build documents doc_create docx "${names[@]}"
names=(); all=(budget forecast_model sales_dashboard); pick "$@"
[ "${#names[@]}" -eq 0 ] || build spreadsheets sheet_create xlsx "${names[@]}"
names=(); all=(form); pick "$@"
if [ "${#names[@]}" -gt 0 ]; then
  dir="$root/skills/pdfs/templates"
  build pdfs doc_create docx form
  cp "$dir/form.docx" "$work/"
  (cd "$work" && "$run" office_to_pdf "{\"file\":\"form.docx\",\"output\":\"page.pdf\"}" \
    pdf_forms "{\"file\":\"page.pdf\",\"op\":\"add\",\"json_file\":\"form.fields.json\",\"output\":\"form.pdf\"}" >/dev/null)
  mv "$work/form.fields.json" "$work/form.pdf" "$dir/"
  echo "skills/pdfs/templates/form.pdf"
fi

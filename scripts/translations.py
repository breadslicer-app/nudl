"""Keeps the translations in step with the texts.

The interface is written in English. Every text to translate is `@tr("...")`
in a `.slint` file or `tr("...")` in Rust (`apps/gui/src/i18n.rs`; the tray
has Slint texts only). Each language is a gettext file,
`<crate>/translations/<lang>/LC_MESSAGES/<package>.po`: Slint bundles it at
build time and the Rust side reads the same file.

    python -I scripts/translations.py           # add new texts, drop old ones
    python -I scripts/translations.py --check   # exit 1 if a .po is out of step or untranslated
    python -I scripts/translations.py --new es  # start a language (then translate its msgstr)

New texts get an empty msgstr, which shows the English until translated.
"""

import argparse
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# (crate dir, package name, Slint dirs, Rust dirs)
DOMAINS = [
    ("apps/gui", "nudl-gui", ["ui"], ["src"]),
    ("crates/tray", "nudl-tray", ["ui"], ["src"]),
]

STRING = r'"((?:[^"\\]|\\.)*)"'
SLINT_TR = re.compile(r"@tr\(\s*" + STRING)
RUST_TR = re.compile(r"\btr\(\s*" + STRING + r"\s*\)")


def extract(crate, slint_dirs, rust_dirs):
    """The texts in source order: msgid -> first file that has it."""
    found = {}
    for d in slint_dirs:
        for p in sorted((ROOT / crate / d).rglob("*.slint")):
            if "kit" in p.relative_to(ROOT / crate).parts:
                continue
            for m in SLINT_TR.finditer(p.read_text(encoding="utf-8")):
                found.setdefault(m.group(1), p.relative_to(ROOT).as_posix())
    for d in rust_dirs:
        for p in sorted((ROOT / crate / d).rglob("*.rs")):
            if p.name == "i18n.rs":
                continue
            for m in RUST_TR.finditer(p.read_text(encoding="utf-8")):
                found.setdefault(m.group(1), p.relative_to(ROOT).as_posix())
    return found


def unquote(line):
    m = re.match(r'^(?:msgid|msgstr|msgctxt)?\s*"(.*)"\s*$', line)
    return m.group(1) if m else None


def read_po(path):
    """msgid -> msgstr (both still escaped as in the file), and the header."""
    entries, header = {}, ""
    key, cur, field = None, {}, None
    for raw in path.read_text(encoding="utf-8").splitlines() + [""]:
        line = raw.strip()
        if not line or line.startswith("#"):
            if "msgid" in cur:
                if cur["msgid"] == "":
                    header = cur.get("msgstr", "")
                else:
                    entries[cur["msgid"]] = cur.get("msgstr", "")
            cur, field = {}, None
            continue
        for f in ("msgctxt", "msgid", "msgstr"):
            if line.startswith(f + " "):
                field = f
                cur[f] = unquote(line)
                break
        else:
            if field and line.startswith('"'):
                cur[field] += unquote(line)
    return entries, header


def write_po(texts, old, header, lang):
    if not header:
        header = (
            f"Language: {lang}\\n"
            "MIME-Version: 1.0\\n"
            "Content-Type: text/plain; charset=UTF-8\\n"
            "Content-Transfer-Encoding: 8bit\\n"
            "Plural-Forms: nplurals=2; plural=(n != 1);\\n"
        )
    out = ['msgid ""', f'msgstr "{header}"', ""]
    for msgid, where in texts.items():
        out += [f"#: {where}", f'msgid "{msgid}"', f'msgstr "{old.get(msgid, "")}"', ""]
    return "\n".join(out)


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--new", metavar="LANG")
    args = ap.parse_args()
    bad = False
    for crate, package, slint_dirs, rust_dirs in DOMAINS:
        texts = extract(crate, slint_dirs, rust_dirs)
        base = ROOT / crate / "translations"
        if args.new:
            (base / args.new / "LC_MESSAGES").mkdir(parents=True, exist_ok=True)
            po = base / args.new / "LC_MESSAGES" / f"{package}.po"
            if not po.exists():
                po.write_text("", encoding="utf-8", newline="\n")
        for po in sorted(base.glob(f"*/LC_MESSAGES/{package}.po")):
            lang = po.parent.parent.name
            old, header = read_po(po) if po.stat().st_size else ({}, "")
            text = write_po(texts, old, header, lang)
            gone = [k for k in old if k not in texts]
            missing = [k for k in texts if not old.get(k)]
            rel = po.relative_to(ROOT).as_posix()
            if args.check:
                if po.read_text(encoding="utf-8") != text:
                    print(f"{rel}: out of step ({len(gone)} old, {sum(k not in old for k in texts)} new texts): run scripts/translations.py")
                    bad = True
                for k in missing:
                    print(f"{rel}: not translated: {k}")
                    bad = True
            else:
                po.write_text(text, encoding="utf-8", newline="\n")
                for k in gone:
                    print(f"{rel}: dropped: {k}")
                for k in missing:
                    print(f"{rel}: to translate: {k}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Build a --symbols TSV sidecar from an authoritative malloc_history report.

This is a migration utility: the input report must come from an authoritative
source (an archived baseline or symbolicated report). It extracts PC -> name
pairs and emits the TSV sidecar format documented in
docs/zh-CN/architecture/symbolication.md (docs/en/architecture/symbolication.md).

Usage:
    sidecar-from-report.py --mode allEvents report.txt > symbols.tsv
    sidecar-from-report.py --mode callTree report.txt > symbols.tsv
"""
import argparse
import re
import sys

ALL_EVENT_FRAME = re.compile(r"0x([0-9a-f]+) \(([^)]*)\) (.*?)(?= \| 0x|$)")
ALL_EVENT_LINE = re.compile(
    r"^(?:ALLOC|VM_ALLOC) (0x[0-9a-f]+)-0x[0-9a-f]+ \[size=(\d+)\]: (.*?) 0x[0-9a-f]+ \("
)
CALLTREE_LINE = re.compile(
    r"^(?:\s*[+|!: ]*)?\d+(?: \([^)]*\))? (.*?)  \(in ([^)]*)\)"
    r"(?: \+ \d+)?  \[0x([0-9a-f]+)\](.*)$"
)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", choices=["allEvents", "callTree"], required=True)
    ap.add_argument("report")
    ap.add_argument("--output", default="-")
    args = ap.parse_args()

    names = {}
    owners = {}
    contents = {}
    with open(args.report, encoding="utf-8", errors="replace") as fh:
        for line in fh:
            line = line.rstrip("\n")
            if args.mode == "allEvents":
                for pc, label, name in ALL_EVENT_FRAME.findall(line):
                    names[int(pc, 16)] = name.rstrip()
                    owners[label] = label
                m = ALL_EVENT_LINE.match(line)
                if m:
                    text = m.group(3).strip()
                    if text:
                        contents[(int(m.group(1), 16), int(m.group(2)))] = text
            else:
                m = CALLTREE_LINE.match(line)
                if not m:
                    continue
                name, label, pc, _tail = m.groups()
                names[int(pc, 16)] = name
                owners[label] = label

    out = sys.stdout if args.output == "-" else open(args.output, "w", encoding="utf-8")
    try:
        for pc, name in sorted(names.items()):
            out.write(f"name\t0x{pc:x}\t{name}\t{name}\n")
        for label in sorted(owners):
            out.write(f"owner\t{label}\t{label}\n")
        for (pc, size), text in sorted(contents.items()):
            out.write(f"content\t0x{pc:x}\t{size}\t{text}\n")
    finally:
        if out is not sys.stdout:
            out.close()


if __name__ == "__main__":
    main()

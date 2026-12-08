#!/usr/bin/env python3
"""Canonicalize a malloc_history call tree for logic-level comparison.

Byte equality is preserved for every node's count, size, name and children.
Only *sibling order* is canonicalized, and only inside a contiguous run of
siblings whose (count, size) are identical.  Those are exactly the ties whose
order comes from implementation details (Foundation sort/pointer order), not
from the tree logic.

Header/trailer lines are emitted verbatim.  A tree line is:
    <2-char marker units><count>[ (<size>)]<rest>
"""
import re
import sys

LINE = re.compile(
    r"^(?P<prefix>(?:(?:\+ |! |: |\| |  ))*)(?P<num>\d+)"
    r"(?: \((?P<size>[^)]*)\))?(?P<rest> .*)?$"
)


class Node:
    __slots__ = ("num", "size", "rest", "children", "key")

    def __init__(self, num, size, rest):
        self.num = num
        self.size = size or ""
        self.rest = rest or ""
        self.children = []
        self.key = ""


def parse_tree(lines):
    roots = []
    stack = []  # (depth, node)
    for line in lines:
        m = LINE.match(line)
        if not m:
            raise ValueError(f"not a tree line: {line!r}")
        depth = len(m.group("prefix")) // 2
        node = Node(m.group("num"), m.group("size"), m.group("rest"))
        while stack and stack[-1][0] >= depth:
            stack.pop()
        if stack:
            stack[-1][1].children.append(node)
        else:
            roots.append(node)
        stack.append((depth, node))
    return roots


def normalize(nodes):
    for node in nodes:
        normalize(node.children)
        node.key = (
            node.num + "\x1f" + node.size + "\x1f" + node.rest + "\x1f"
            + "".join(child.key for child in node.children)
        )
    out = []
    i = 0
    while i < len(nodes):
        weight = (nodes[i].num, nodes[i].size)
        j = i + 1
        while j < len(nodes) and (nodes[j].num, nodes[j].size) == weight:
            j += 1
        group = nodes[i:j]
        if len(group) > 1:
            group = sorted(group, key=lambda n: n.key)
        out.extend(group)
        i = j
    nodes[:] = out


def emit(nodes, depth, out):
    for node in nodes:
        out.append("  " * depth + f"{node.num}" + (f" ({node.size})" if node.size else "") + node.rest)
        emit(node.children, depth + 1, out)


def main():
    lines = sys.stdin.read().splitlines()
    start = None
    for i, line in enumerate(lines):
        if LINE.match(line) and len(LINE.match(line).group("prefix")) % 2 == 0:
            start = i
            break
    if start is None:
        sys.stdout.write("\n".join(lines) + ("\n" if lines else ""))
        return
    end = start
    while end < len(lines) and LINE.match(lines[end]):
        end += 1
    header = lines[:start]
    tree_lines = lines[start:end]
    trailer = lines[end:]
    try:
        roots = parse_tree(tree_lines)
    except ValueError:
        sys.stdout.write("\n".join(lines) + ("\n" if lines else ""))
        return
    normalize(roots)
    out = list(header)
    emit(roots, 0, out)
    out.extend(trailer)
    sys.stdout.write("\n".join(out) + "\n")


if __name__ == "__main__":
    main()

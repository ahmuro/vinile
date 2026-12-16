#!/usr/bin/env python3
"""Dev-only: what a screen reader finds in a running Vinile, through AT-SPI (as Orca reads it).

    python3 -I tools/a11y_audit.py <pid> [--all]

Walks the accessibility tree of the Vinile with that process id and lists what is showing:
* controls without a name (buttons, toggles, sliders, menu items, list items…): a screen
  reader can only say "button";
* things the keyboard can reach (focusable) that have no name and no named content;
* with --all, every showing node (role, name, description), indented.

Similar findings are grouped, with how many there are and where (the named ancestors).

Left out: scroll bars (never named, read by their position), the links inside a label with
text (GTK gives these no name of their own; a screen reader reads the label's text), and list
items the keyboard can't reach (containers of a hero or a row of cards).
"""
import sys

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

CONTROLS = {
    "push button", "toggle button", "check box", "radio button", "menu item", "check menu item",
    "radio menu item", "slider", "spin button", "combo box", "link", "switch", "page tab",
    "list item", "tree item", "table cell", "entry", "text", "password text",
    "toggle", "button",
}


def states(n):
    s = n.get_state_set()
    return {name for name, st in [("showing", Atspi.StateType.SHOWING), ("focusable", Atspi.StateType.FOCUSABLE),
                                   ("focused", Atspi.StateType.FOCUSED), ("enabled", Atspi.StateType.ENABLED),
                                   ("sensitive", Atspi.StateType.SENSITIVE), ("checked", Atspi.StateType.CHECKED),
                                   ("pressed", Atspi.StateType.PRESSED)] if s.contains(st)}


def named_content(n, depth=0):
    """Text a screen reader may read out of the children (labels inside a button)."""
    if depth > 4:
        return ""
    for i in range(n.get_child_count()):
        c = n.get_child_at_index(i)
        if not c:
            continue
        if c.get_name():
            return c.get_name()
        t = named_content(c, depth + 1)
        if t:
            return t
    return ""


def main():
    pid = int(sys.argv[1])
    show_all = "--all" in sys.argv
    desk = Atspi.get_desktop(0)
    apps = [desk.get_child_at_index(i) for i in range(desk.get_child_count())]
    app = next((a for a in apps if a and a.get_process_id() == pid), None)
    if not app:
        sys.exit(f"no accessible application with pid {pid}")
    problems = {}
    total = [0, 0]

    def walk(n, path, depth, parent_role, parent_named):
        try:
            role, name, desc, st = n.get_role_name(), n.get_name() or "", n.get_description() or "", states(n)
        except Exception:
            return
        if "showing" not in st and depth > 1:
            return
        total[0] += 1
        if show_all:
            extra = f" [{desc}]" if desc else ""
            print(f"{'  ' * depth}{role} {name!r}{extra} {' '.join(sorted(st - {'showing', 'enabled', 'sensitive'}))}")
        where = " > ".join(p for p in path[-3:] if p)
        in_label = role == "link" and (parent_role, parent_named) == ("label", True)
        # A list item the keyboard can't reach is only a container (of a hero, a row of cards).
        holder = role in ("list item", "tree item", "table cell") and "focusable" not in st
        if in_label or holder:
            pass
        elif role in CONTROLS and not name and not named_content(n):
            problems.setdefault(("control without a name", role, desc, where), 0)
            problems[("control without a name", role, desc, where)] += 1
        elif "focusable" in st and role not in CONTROLS and not name and not named_content(n):
            problems.setdefault(("focusable, nothing to read", role, desc, where), 0)
            problems[("focusable, nothing to read", role, desc, where)] += 1
        if "focusable" in st:
            total[1] += 1
        label = f"{role}:{name}" if name else ""
        for i in range(n.get_child_count()):
            c = n.get_child_at_index(i)
            if c:
                walk(c, path + [label], depth + 1, role, bool(name or named_content(n)))

    walk(app, [], 0, "", False)
    print(f"{total[0]} showing nodes, {total[1]} focusable; {sum(problems.values())} findings in {len(problems)} groups")
    for (kind, role, desc, where), k in sorted(problems.items(), key=lambda x: (x[0][0], -x[1])):
        print(f"  {k:4} × {kind}: {role}" + (f" (tooltip/description: {desc!r})" if desc else "") + (f"  in {where}" if where else ""))


if __name__ == "__main__":
    main()

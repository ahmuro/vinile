#!/usr/bin/env python3
"""Writes `ui/Icons.kt`: the desktop app's icons (crates/app/data/icons) and some of Adwaita's
(from the system's icon theme), as Compose vectors. Only needed when one is added: put it in ICONS.

    python3 -I android/tools/icons.py
"""
import pathlib
import re
import xml.etree.ElementTree as ET

REPO = pathlib.Path(__file__).resolve().parents[2]
WHERE = [REPO / "crates/app/data/icons", pathlib.Path("/usr/share/icons/Adwaita/symbolic")]
OUT = REPO / "android/app/src/main/kotlin/app/vinile/ui/Icons.kt"
ICONS = {
    "Home": "user-home", "Search": "system-search", "Library": "vinile-album", "Insights": "vinile-insights",
    "Back": "go-previous", "More": "view-more", "Down": "go-down", "Clear": "window-close", "Check": "object-select", "Add": "list-add",
    "Play": "media-playback-start", "Pause": "media-playback-pause", "Next": "media-skip-forward", "Previous": "media-skip-backward",
    "Shuffle": "media-playlist-shuffle", "Repeat": "media-playlist-repeat", "Radio": "vinile-radio",
    "Heart": "vinile-heart", "HeartFilled": "vinile-heart-filled", "PlayNext": "vinile-play-next", "QueueAdd": "vinile-queue-add",
    "Queue": "vinile-queue", "Playlist": "vinile-playlist", "Artist": "vinile-artist", "Info": "vinile-info", "Lyrics": "vinile-lyrics",
    "Genre": "vinile-genre", "Track": "vinile-track", "Computer": "computer", "Settings": "emblem-system", "Edit": "document-edit",
    "Delete": "user-trash", "Drag": "list-drag-handle", "Headphones": "audio-headphones",
}


def num(v):
    return f"{float(v):.4f}".rstrip("0").rstrip(".")


def shape(e):
    """An element as path data."""
    a = lambda k, d="0": float(e.get(k, d).removesuffix("px"))
    match e.tag.split("}")[-1]:
        case "path":
            return e.get("d")
        case "circle":
            x, y, r = a("cx"), a("cy"), a("r")
            return f"M{num(x - r)} {num(y)}a{num(r)} {num(r)} 0 1 0 {num(2 * r)} 0a{num(r)} {num(r)} 0 1 0 {num(-2 * r)} 0z"
        case "rect":
            x, y, w, h = a("x"), a("y"), a("width"), a("height")
            r = min(a("rx", e.get("ry", "0")), w / 2, h / 2)
            c = f"a{num(r)} {num(r)} 0 0 1 " if r else ""
            arc = lambda dx, dy: f"{c}{num(dx)} {num(dy)}" if r else ""
            return f"M{num(x + r)} {num(y)}h{num(w - 2 * r)}{arc(r, r)}v{num(h - 2 * r)}{arc(-r, r)}h{num(2 * r - w)}{arc(-r, -r)}v{num(2 * r - h)}{arc(r, -r)}z"
    return None


out = []
for name, icon in ICONS.items():
    f = next((f for d in WHERE for f in sorted(d.rglob(f"{icon}-symbolic.svg"))), None)
    if f is None:
        raise SystemExit(f"{icon}: not found")
    root = ET.parse(f).getroot()
    box = [float(n) for n in root.get("viewBox", "0 0 16 16").split()]
    if box != [0, 0, 16, 16]:
        raise SystemExit(f"{f}: {box}")
    hidden = {c for d in root.iter() if d.tag.endswith(("defs", "clipPath", "metadata")) for c in d.iter()}
    parts = []
    for e in root.iter():
        if e.get("transform") or e.get("stroke", "none") != "none":
            raise SystemExit(f"{f}: a {e.tag} this script can't turn into a path")
        d = None if e in hidden else shape(e)
        if d:
            even = "evenodd" in (e.get("fill-rule", "") + e.get("style", ""))
            parts.append(("~" if even else "") + re.sub(r"\s+", " ", d.strip()))
    args = ", ".join(f'"{p}"' for p in parts)
    out.append(f"    val {name} by icon({args})\n")

OUT.write_text(f'''package app.vinile.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

// Written by android/tools/icons.py. The desktop's own icons, and Adwaita's (LGPL 3 or CC BY-SA 3.0).
object Icons {{
{"".join(out)}
    /** "~": where its shapes overlap, there is a hole. */
    private fun icon(vararg paths: String) = lazy(LazyThreadSafetyMode.NONE) {{
        ImageVector.Builder(defaultWidth = 16.dp, defaultHeight = 16.dp, viewportWidth = 16f, viewportHeight = 16f).apply {{
            for (p in paths) addPath(
                addPathNodes(p.removePrefix("~")), if (p.startsWith("~")) PathFillType.EvenOdd else PathFillType.NonZero, fill = SolidColor(Color.White),
            )
        }}.build()
    }}
}}
''')
print(f"{len(out)} icons")

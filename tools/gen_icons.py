#!/usr/bin/env python3
"""Generate Vinile's custom 16px symbolic icons (fill-only paths, recolourable by GTK)."""
import math, os, sys

OUT = sys.argv[1]
FG = "#2e3436"

def svg(name, body):
    with open(os.path.join(OUT, f"vinile-{name}-symbolic.svg"), "w") as f:
        f.write(f'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">{body}</svg>\n')

def heart_path(cx_off, cy, r, bottom):
    # Two circles (centres 8±cx_off, cy, radius r) joined by tangents to the bottom point.
    def tangent(cx):
        dx, dy = bottom[0] - cx, bottom[1] - cy
        d = math.hypot(dx, dy)
        a = math.atan2(dy, dx)
        b = math.acos(r / d)
        return a, b
    lx, rx = 8 - cx_off, 8 + cx_off
    a, b = tangent(lx)
    t1 = (lx + r * math.cos(a + b), cy + r * math.sin(a + b))  # left tangent point
    a2, b2 = tangent(rx)
    t2 = (rx + r * math.cos(a2 - b2), cy + r * math.sin(a2 - b2))  # right tangent point
    # meeting point of circles at top centre
    dip_y = cy - math.sqrt(max(r * r - cx_off * cx_off, 0))
    f = lambda v: f"{v:.3f}"
    return (f"M{f(bottom[0])} {f(bottom[1])} L{f(t1[0])} {f(t1[1])} "
            f"A{f(r)} {f(r)} 0 1 1 8 {f(dip_y)} A{f(r)} {f(r)} 0 1 1 {f(t2[0])} {f(t2[1])} Z")

outer = heart_path(3.05, 6.0, 3.45, (8, 14.6))
inner = heart_path(3.05, 6.0, 2.05, (8, 12.5))
svg("heart", f'<path fill="{FG}" fill-rule="evenodd" d="{outer} {inner}"/>')
svg("heart-filled", f'<path fill="{FG}" d="{outer}"/>')

# Info: ring + dot + stem
svg("info", f'<path fill="{FG}" fill-rule="evenodd" d="M8 1a7 7 0 1 0 0 14A7 7 0 0 0 8 1zm0 1.5a5.5 5.5 0 1 1 0 11a5.5 5.5 0 0 1 0-11z"/>'
            f'<circle fill="{FG}" cx="8" cy="5" r="1"/><rect fill="{FG}" x="7.25" y="7" width="1.5" height="4.5" rx=".5"/>')

# Genre tag: rounded tag with a hole
svg("genre", f'<path fill="{FG}" fill-rule="evenodd" d="M2 3a1 1 0 0 1 1-1h5.2a1 1 0 0 1 .7.3l5.8 5.8a1 1 0 0 1 0 1.4l-5.2 5.2a1 1 0 0 1-1.4 0L2.3 8.9A1 1 0 0 1 2 8.2zm3 1a1.25 1.25 0 1 0 0 2.5A1.25 1.25 0 0 0 5 4z"/>')

# Queue: three lines and a play triangle
svg("queue", f'<rect fill="{FG}" x="1" y="2.5" width="10" height="1.5" rx=".75"/><rect fill="{FG}" x="1" y="6.5" width="10" height="1.5" rx=".75"/>'
             f'<rect fill="{FG}" x="1" y="10.5" width="6" height="1.5" rx=".75"/><path fill="{FG}" d="M10 9.5v5l4.5-2.5z"/>')

# Playlist: lines and a note
svg("playlist", f'<rect fill="{FG}" x="1" y="2.5" width="9" height="1.5" rx=".75"/><rect fill="{FG}" x="1" y="6.5" width="9" height="1.5" rx=".75"/>'
                f'<rect fill="{FG}" x="1" y="10.5" width="5" height="1.5" rx=".75"/><circle fill="{FG}" cx="11.5" cy="12.5" r="2"/>'
                f'<path fill="{FG}" d="M12.75 4h1.5v1.6l1.75.6v1.5l-1.75-.6v5.4h-1.5z"/>')

# Lyrics: microphone
svg("lyrics", f'<rect fill="{FG}" x="5.5" y="1" width="5" height="8.5" rx="2.5"/>'
              f'<path fill="{FG}" d="M3.25 7.25a.75.75 0 0 1 .75.75a4 4 0 0 0 8 0a.75.75 0 0 1 1.5 0a5.5 5.5 0 0 1-4.75 5.45V14.5h2a.75.75 0 0 1 0 1.5h-5.5a.75.75 0 0 1 0-1.5h2v-1.05A5.5 5.5 0 0 1 2.5 8a.75.75 0 0 1 .75-.75z"/>')

# Generated playlists: sparkles
svg("generated", f'<path fill="{FG}" d="M6.5 2c.45 3.3 1.7 4.55 5 5c-3.3.45-4.55 1.7-5 5c-.45-3.3-1.7-4.55-5-5c3.3-.45 4.55-1.7 5-5z"/>'
                 f'<path fill="{FG}" d="M12.5 9.5c.25 1.8.95 2.5 2.75 2.75c-1.8.25-2.5.95-2.75 2.75c-.25-1.8-.95-2.5-2.75-2.75c1.8-.25 2.5-.95 2.75-2.75z"/>'
                 f'<path fill="{FG}" d="M12.5 1c.2 1.3.7 1.8 2 2c-1.3.2-1.8.7-2 2c-.2-1.3-.7-1.8-2-2c1.3-.2 1.8-.7 2-2z"/>')

# Albums: disc
svg("album", f'<path fill="{FG}" fill-rule="evenodd" d="M8 1a7 7 0 1 0 0 14A7 7 0 0 0 8 1zm0 1.5a5.5 5.5 0 1 1 0 11a5.5 5.5 0 0 1 0-11zM8 6a2 2 0 1 0 0 4a2 2 0 0 0 0-4z"/>')

# Artists: person
svg("artist", f'<circle fill="{FG}" cx="8" cy="4.75" r="3.25"/><path fill="{FG}" d="M2 14.25C2 11.3 4.7 9.5 8 9.5s6 1.8 6 4.75a.75.75 0 0 1-.75.75H2.75A.75.75 0 0 1 2 14.25z"/>')

# Tracks: note
svg("track", f'<circle fill="{FG}" cx="5" cy="12" r="2.5"/><path fill="{FG}" d="M6.25 2.6a.75.75 0 0 1 .55-.72l6.5-1.75a.75.75 0 0 1 .95.72V11h-1.5V4.1l-5 1.35V12h-1.5z"/><circle fill="{FG}" cx="11.75" cy="11" r="2.25"/>')

# Radio: concentric waves
svg("radio", f'<circle fill="{FG}" cx="8" cy="8" r="1.75"/>'
             f'<path fill="{FG}" d="M4.46 4.46a.75.75 0 0 1 0 1.06a3.5 3.5 0 0 0 0 4.96a.75.75 0 1 1-1.06 1.06a5 5 0 0 1 0-7.08a.75.75 0 0 1 1.06 0zm7.08 0a.75.75 0 0 1 1.06 0a5 5 0 0 1 0 7.08a.75.75 0 0 1-1.06-1.06a3.5 3.5 0 0 0 0-4.96a.75.75 0 0 1 0-1.06z"/>'
             f'<path fill="{FG}" d="M2.34 2.34a.75.75 0 0 1 0 1.06a6.5 6.5 0 0 0 0 9.2a.75.75 0 1 1-1.06 1.06a8 8 0 0 1 0-11.32a.75.75 0 0 1 1.06 0zm11.32 0a.75.75 0 0 1 1.06 0a8 8 0 0 1 0 11.32a.75.75 0 1 1-1.06-1.06a6.5 6.5 0 0 0 0-9.2a.75.75 0 0 1 0-1.06z"/>')
# Play next: a play triangle on the first line, more lines below
svg("play-next", f'<path fill="{FG}" d="M1 1.25v5.5l4.75-2.75z"/><rect fill="{FG}" x="7.5" y="3.25" width="7.5" height="1.5" rx=".75"/>'
                 f'<rect fill="{FG}" x="1" y="8.25" width="14" height="1.5" rx=".75"/><rect fill="{FG}" x="1" y="12.25" width="14" height="1.5" rx=".75"/>')

# Add to queue: lines and a plus
svg("queue-add", f'<rect fill="{FG}" x="1" y="2.5" width="11" height="1.5" rx=".75"/><rect fill="{FG}" x="1" y="6.5" width="11" height="1.5" rx=".75"/>'
                 f'<rect fill="{FG}" x="1" y="10.5" width="6" height="1.5" rx=".75"/>'
                 f'<rect fill="{FG}" x="11.25" y="8.5" width="1.5" height="7" rx=".75"/><rect fill="{FG}" x="8.5" y="11.25" width="7" height="1.5" rx=".75"/>')
print("ok")

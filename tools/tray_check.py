#!/usr/bin/env python3
"""Checks Vinile's tray icon against a pretend desktop tray.

Run it on a private session bus and a hidden display (see docs/development.md, Tests):

    python3 -I tools/tray_check.py <vinile> <data-dir>

<data-dir> is a scratch copy of a profile with a few tracks, with "keep_playing_on_close" and
"tray_icon" on. Plays into the silent sink. Needs PyGObject.
"""
import re
import subprocess
import sys
import tempfile
import time

from gi.repository import Gio, GLib

WATCHER = "org.kde.StatusNotifierWatcher"
XML = """<node><interface name="org.kde.StatusNotifierWatcher">
<method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
<property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
<signal name="StatusNotifierHostRegistered"/><signal name="StatusNotifierHostUnregistered"/>
</interface></node>"""

vinile, data = sys.argv[1:3]
context = GLib.MainContext.default()
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
if bus.call_sync("org.freedesktop.DBus", "/", "org.freedesktop.DBus", "NameHasOwner", GLib.Variant("(s)", (WATCHER,)), None, 0, -1, None).unpack()[0]:
    sys.exit("This bus has a tray already: run this with dbus-run-session.")
items = []
fails = 0


def called(_conn, _sender, _path, _iface, method, args, invocation):
    if method == "RegisterStatusNotifierItem":
        items.append(args.unpack()[0])
    invocation.return_value(None)


bus.register_object("/StatusNotifierWatcher", Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], called, lambda *_: GLib.Variant("b", True), None)


def tray_on():
    return Gio.bus_own_name_on_connection(bus, WATCHER, Gio.BusNameOwnerFlags.NONE, None, None)


def until(f, seconds):
    end = time.time() + seconds
    while time.time() < end:
        while context.iteration(False):
            pass
        if f():
            return True
        time.sleep(0.02)
    return bool(f())


def check(what, ok, got=""):
    global fails
    fails += not ok
    print(f"  {'ok  ' if ok else 'FAIL'} {what}{'' if ok else f': {got}'}", flush=True)


def call(path, iface, method, args):
    return bus.call_sync(items[0], path, iface, method, args, None, 0, 3000, None).unpack()


def prop(name):
    return call("/StatusNotifierItem", "org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", name)))[0]


def menu():
    _, (_, _, children) = call("/MenuBar", "com.canonical.dbusmenu", "GetLayout", GLib.Variant("(iias)", (0, -1, [])))
    return [(c[0], c[1].get("label")) for c in children if c[1].get("type") != "separator"]


def has(label):
    return lambda: any(m[1] == label for m in menu())


def press(label):
    item = next(m[0] for m in menu() if m[1] == label)
    call("/MenuBar", "com.canonical.dbusmenu", "Event", GLib.Variant("(isvu)", (item, "clicked", GLib.Variant("s", ""), 0)))


with tempfile.NamedTemporaryFile("w+") as out:
    options = ["--data-dir", data, "--output-target", "vinile-check-sink", "--tray", "--autoplay", "--close-after", "9000"]
    tray = tray_on()
    app = subprocess.Popen([vinile, *options], stdout=out, stderr=out)

    def said(text):
        with open(out.name) as f:
            return text in re.sub(r"\x1b\[\d*m", "", f.read())

    try:
        check("the icon registers", until(lambda: items, 15))
        check("it has a name and a picture", prop("Title") == "Vinile" and bool(prop("IconName") or prop("IconPixmap")))
        check("playing: the menu offers Pause", until(has("Pause"), 6), menu())
        before = menu()[0][1]
        press("Next")
        check("Next: another track", until(lambda: menu()[0][1] != before, 5), before)
        press("Pause")
        check("Pause: the menu offers Play", until(has("Play"), 5), menu())
        check("the window closes while paused, and Vinile stays", until(lambda: said("Vinile stays in the tray"), 15) and app.poll() is None, app.poll())
        Gio.bus_unown_name(tray)
        check("without the tray, the window comes back", until(lambda: said("the tray icon is gone: showing the window"), 8))
        n = len(items)
        tray = tray_on()
        check("with the tray back, so is the icon", until(lambda: len(items) > n, 5))
        press("Show Vinile")
        check("Show Vinile", until(lambda: said("the tray icon asks for the window"), 3))
        press("Quit")
        check("Quit", until(lambda: app.poll() == 0, 8), app.poll())
    finally:
        if app.poll() is None:
            app.kill()
print("PASSED" if not fails else "FAILED")
sys.exit(bool(fails))

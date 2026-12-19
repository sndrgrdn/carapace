#!/usr/bin/env python3
"""Live VM integration checklist for Gary WM.

Runs in the guest only (scripts/vm-check.sh copies it in and runs it over ssh); it refuses to run anywhere but in a
virtual machine. Each step ends PASS, FAIL, or MANUAL (what no script can do, with what a person must look at), with
its evidence: log lines, command output, window frames. Key presses, clicks and drags are posted inside the guest by
the helper tools that scripts/vm/guest/setup.sh built in ~/gary-wm-vm/bin.

    python3 check.py --app ~/Applications/GaryWM.app [--steps 1,3,6-7] [--json report.json]
                     [--panic-app PATH]

Exit status: 0 when no step failed, 1 when one did, 97 outside a VM.
"""
import argparse, json, os, plistlib, re, signal, subprocess, sys, threading, time

HOME = os.path.expanduser("~")
BIN = os.path.join(HOME, "gary-wm-vm", "bin")
LOG = os.path.join(HOME, "Library", "Logs", "gary-wm.log")
CONFIG = os.path.join(HOME, ".config", "gary", "wm.toml")
DOCS = "/tmp/gary-wm-check"
TEXTEDIT = "com.apple.TextEdit"

# What the log says. Adjust here when the app's wording changes.
READY = re.compile(r"STATUS:READY|^READY$", re.M)
RELOAD = re.compile(r"(?i)config.*(reload|loaded|applied)")
STOP_WITHOUT_CORE = "driver: stopping without the core's exit"
RESTORED = re.compile(r"recovery: restored \d+ of \d+")
PANIC = re.compile(r"(?i)panick?ed")
DROP = re.compile(r"(?i)\bdrop(ped)?\b")

# Virtual key codes.
KEY = {"2": 19, "w": 13, "escape": 53}


def in_vm():
    out = subprocess.run(["sysctl", "-n", "kern.hv_vmm_present"], capture_output=True, text=True).stdout.strip()
    return out == "1"


def sh(*cmd, timeout=15, input=None):
    """Runs a command; (exit status or None on timeout, stdout + stderr)."""
    try:
        p = subprocess.run([str(c) for c in cmd], capture_output=True, text=True, timeout=timeout, input=input)
        return p.returncode, (p.stdout + p.stderr).strip()
    except subprocess.TimeoutExpired as e:
        out = (e.stdout or b"") + (e.stderr or b"")
        return None, (out.decode(errors="replace") if isinstance(out, bytes) else out).strip()


def osa(script, timeout=15):
    return sh("osascript", "-e", script, timeout=timeout)


def ensure_tool(name):
    """Returns a helper tool's path, building it first when missing or older than its source."""
    binary, source = os.path.join(BIN, name), os.path.join(HOME, "gary-wm-vm", "tools", name + ".swift")
    if os.path.exists(source) and (not os.path.exists(binary) or os.path.getmtime(binary) < os.path.getmtime(source)):
        os.makedirs(BIN, exist_ok=True)
        sh("swiftc", "-O", source, "-o", binary, timeout=300)
    return binary


def tool(name, *args, timeout=20):
    """Runs a helper tool, building it first from ~/gary-wm-vm/tools when it is missing or older than its source."""
    return sh(ensure_tool(name), *args, timeout=timeout)


class Log:
    """The app's log from an offset: what was written since the mark."""

    def __init__(self, path=LOG):
        self.path, self.offset = path, 0

    def mark(self):
        self.offset = os.path.getsize(self.path) if os.path.exists(self.path) else 0

    def new(self):
        if not os.path.exists(self.path): return ""
        with open(self.path, errors="replace") as f:
            f.seek(min(self.offset, os.path.getsize(self.path)))
            return f.read()

    def wait(self, pattern, seconds):
        end = time.time() + seconds
        while time.time() < end:
            if re.search(pattern, self.new()): return True
            time.sleep(0.2)
        return False


def tail(text, n=8):
    lines = [l for l in text.splitlines() if l.strip()]
    return lines[-n:]


class Checker:
    def __init__(self, app, panic_app=None):
        self.app = app.rstrip("/")
        self.bin = os.path.join(self.app, "Contents", "MacOS", "gary-wm")
        with open(os.path.join(self.app, "Contents", "Info.plist"), "rb") as f:
            self.bundle_id = plistlib.load(f).get("CFBundleIdentifier", "com.sndrgrdn.gary-wm")
        self.panic_app = panic_app
        self.log = Log()

    # The config: the checker's own, then none again.

    def write_config(self, text, reload=True):
        """Writes a config of the checker's own; with reload, `reload-config`'s (exit status, reply)."""
        os.makedirs(os.path.dirname(CONFIG), exist_ok=True)
        if os.path.lexists(CONFIG): os.remove(CONFIG)
        with open(CONFIG, "w") as f: f.write("# written by vm-check\n" + text)
        if not reload: return None, ""
        time.sleep(0.5)
        return self.cli("reload-config")

    def clear_config(self):
        if os.path.lexists(CONFIG): os.remove(CONFIG)
        time.sleep(0.5)
        self.cli("reload-config")
        time.sleep(1)

    # The app.

    def pids(self):
        code, out = sh("pgrep", "-f", re.escape(self.bin))
        return [int(p) for p in out.split()] if code == 0 else []

    def running(self):
        return bool(self.pids())

    def quit_app(self, seconds=5):
        for pid in self.pids():
            try: os.kill(pid, signal.SIGTERM)
            except ProcessLookupError: pass
        end = time.time() + seconds
        while time.time() < end and self.running(): time.sleep(0.1)
        for pid in self.pids():
            try: os.kill(pid, signal.SIGKILL)
            except ProcessLookupError: pass
        time.sleep(0.5)

    def launch(self, wait=20):
        """Opens the bundle as Finder would; whether STATUS:READY arrived."""
        self.log.mark()
        sh("open", self.app)
        return self.log.wait(READY.pattern, wait)

    def ensure_running(self):
        if not self.running() or not self.cli_answers():
            self.quit_app()
            self.launch()

    def cli(self, *args, timeout=10):
        return sh(self.bin, *args, timeout=timeout)

    def cli_answers(self):
        code, _ = self.cli("list-workspaces", timeout=5)
        return code == 0

    def state(self):
        code, out = self.cli("debug-state")
        if code != 0: return None
        try: return json.loads(out)
        except ValueError: return None

    def wait_exit(self, seconds):
        start = time.time()
        while time.time() - start < seconds:
            if not self.running(): return time.time() - start
            time.sleep(0.05)
        return None

    def debug(self, verb, *args):
        """Run `gary-wm debug ax-<verb>` (falling back to `<verb>`)."""
        code, out = self.cli("debug", "ax-" + verb, *args)
        if code != 0 and re.search(r"(?i)usage|unknown", out):
            code, out = self.cli("debug", verb, *args)
        return code, out

    # The status menu, through System Events.

    def process_ref(self):
        pid = (self.pids() or [0])[0]
        return f'(first process whose unix id is {pid})'

    # The status item is in the process's last menu bar (an accessory app has no other). A click on a menu bar
    # item or a menu item waits until the menu closes, so clicks ignore the reply.
    STATUS = "menu bar item 1 of last menu bar"

    def menu_items(self):
        """Opens the status menu; (exit status, its item names). The menu stays open: close_menu closes it."""
        code, out = osa(f'tell application "System Events" to tell {self.process_ref()}\n'
                        f'ignoring application responses\nclick {self.STATUS}\nend ignoring\nend tell\n'
                        f'delay 0.5\n'
                        f'tell application "System Events" to tell {self.process_ref()} to '
                        f'get name of menu items of menu 1 of {self.STATUS}')
        return code, out

    def close_menu(self):
        tool("keys", KEY["escape"])

    def click_menu(self, pattern):
        """Opens the status menu and clicks the first item whose name matches; the name clicked, or None."""
        code, out = self.menu_items()
        if code != 0:
            return None
        names = [n.strip() for n in out.split(",") if n.strip() != "missing value"]
        name = next((n for n in names if re.search(pattern, n)), None)
        if name is None:
            self.close_menu()
            return None
        osa(f'tell application "System Events" to tell {self.process_ref()}\n'
            f'click menu item {json.dumps(name)} of menu 1 of {self.STATUS}\n'
            f'end tell')
        return name

    # TextEdit windows.

    def textedit_reset(self):
        for app in ("System Settings", "TextEdit", "Weather", "Terminal"):  # stray desktop/base-image windows
            sh("pkill", "-x", app)
        # Finder's windows (one reopens at login) tile too: a lone TextEdit window would share the screen.
        # Through System Events: osascript's AppleEvents to Finder time out in this image.
        osa('tell application "System Events" to tell process "Finder" to repeat with w in (get every window)\n'
            'click (first button of w whose subrole is "AXCloseButton")\nend repeat')
        time.sleep(1)
        sh("rm", "-rf", DOCS)
        os.makedirs(DOCS, exist_ok=True)

    def open_docs(self, n, prefix="doc"):
        for i in range(1, n + 1):
            path = f"{DOCS}/{prefix}-{i}.txt"
            with open(path, "w") as f: f.write(f"{prefix} {i}\n")
            sh("open", "-a", "TextEdit", path)
            time.sleep(1)
        time.sleep(1)

    def frames(self):
        """TextEdit's windows by title: (x, y, w, h), from System Events."""
        code, out = osa('tell application "System Events" to tell process "TextEdit" to '
                        'get {name, position, size} of every window')
        if code != 0 or not out: return {}
        parts = [p.strip() for p in out.split(",")]
        n = len(parts) // 5
        names, nums = parts[:n], [float(p) for p in parts[n:]]
        pos, size = nums[:2 * n], nums[2 * n:]
        return {names[i]: (pos[2 * i], pos[2 * i + 1], size[2 * i], size[2 * i + 1]) for i in range(n)}

    def set_frame(self, name, frame):
        x, y, w, h = (int(v) for v in frame)
        osa(f'tell application "System Events" to tell process "TextEdit" to tell window {json.dumps(name)}\n'
            f'set position to {{{x}, {y}}}\nset size to {{{w}, {h}}}\nend tell')

    def textedit_ids(self):
        s = self.state() or {}
        return [w["id"] for w in s.get("windows", []) if w.get("bundle-id") == TEXTEDIT and w.get("normal")]

    def front_text(self):
        code, out = osa('tell application "System Events" to tell process "TextEdit" to '
                        'get value of text area 1 of scroll area 1 of window 1')
        return out if code == 0 else None

    # Shared setup for the restore steps: windows at known frames, then the app tiles them.

    def tiled_windows(self):
        self.quit_app()
        self.textedit_reset()
        self.open_docs(2, "restore")
        names = sorted(self.frames())
        known = [(60, 80, 500, 400), (620, 120, 450, 350)]
        for name, frame in zip(names, known): self.set_frame(name, frame)
        time.sleep(0.5)
        before = self.frames()
        ready = self.launch()
        time.sleep(3)
        tiled = self.frames()
        return before, tiled, ready


def same(a, b, within=2):
    return a.keys() == b.keys() and all(all(abs(x - y) <= within for x, y in zip(a[k], b[k])) for k in a)


def restored(c, before, label):
    after = c.frames()
    ok = same(before, after)
    return ok, [f"{label}: frames before tiling {before}", f"{label}: frames after exit {after}"]


# The steps. Each returns (verdict, evidence lines).

def step1(c):
    """Launch: no Dock icon, no status item by default, STATUS:READY in gary-wm.log."""
    c.quit_app()
    ready = c.launch()
    time.sleep(1)
    pid = (c.pids() or [None])[0]
    _, kind = sh("lsappinfo", "info", "-only", "ApplicationType", str(pid))
    code, items = osa(f'tell application "System Events" to tell {c.process_ref()} to count menu bar items of last menu bar')
    status_hidden = code != 0 or (items.strip().isdigit() and int(items) == 0)
    accessory = "UIElement" in kind or "BackgroundOnly" in kind
    kind = " ".join(re.findall(r'type="[^"]*"', kind)) or kind
    ev = [f"pid {pid}", f"STATUS:READY seen: {ready}", f"lsappinfo: {kind or '(nothing)'}",
          f"status items: {items}", *tail(c.log.new())]
    return ("PASS" if ready and accessory and status_hidden else "FAIL"), ev


def step2(c):
    """CLI answers, early in launch and during quit: an answer or `no reply from the app`, never a hang."""
    c.ensure_running()
    ev, ok = [], True
    for args in (["list-workspaces"], ["enable", "off"], ["enable", "on"]):
        code, out = c.cli(*args, timeout=5)
        ev.append(f"gary-wm {' '.join(args)}: exit {code}: {out[:200]!r}")
        ok &= code == 0
    c.quit_app()
    sh("open", c.app)
    time.sleep(0.3)
    start = time.time()
    code, out = c.cli("list-workspaces", timeout=5)
    ev.append(f"0.3 s after open: exit {code} in {time.time() - start:.2f} s: {out[:200]!r}")
    ok &= code is not None
    c.log.wait(READY.pattern, 20)
    time.sleep(1)
    pid = (c.pids() or [None])[0]
    if pid: os.kill(pid, signal.SIGTERM)
    start = time.time()
    code, out = c.cli("list-workspaces", timeout=5)
    ev.append(f"during quit: exit {code} in {time.time() - start:.2f} s: {out[:200]!r}")
    ok &= code is not None
    c.wait_exit(5)
    c.launch()
    return ("PASS" if ok else "FAIL"), ev


def step3(c):
    """alt-2 is swallowed, and the log has the command line."""
    c.ensure_running()
    c.textedit_reset()
    c.open_docs(1, "keys")
    sh("open", "-a", "TextEdit")
    time.sleep(1)
    text_before = c.front_text()
    c.log.mark()
    tool("keys", KEY["2"], "alt")
    time.sleep(1.5)
    lines = tail(c.log.new())
    # alt-2 moves to workspace 2, where the document is not; come back before reading it.
    c.cli("workspace", "1")
    time.sleep(1.5)
    sh("open", "-a", "TextEdit")
    time.sleep(0.5)
    text_after = c.front_text()
    swallowed = text_before is not None and text_before == text_after
    ev = [f"document text before {text_before!r}, after {text_after!r}", "new log lines:", *lines]
    return ("PASS" if swallowed and lines else "FAIL"), ev


def step5(c):
    """The status menu, opened repeatedly: no crash."""
    c.ensure_running()
    c.write_config("status-item = true\n")
    time.sleep(0.5)
    c.log.mark()
    ev, ok = [], True
    try:
        for i in range(10):
            code, out = c.menu_items()
            ok &= code == 0 and bool(out)
            if i in (0, 9): ev.append(f"open {i + 1}: exit {code}: {out[:300]!r}")
            c.close_menu()
            time.sleep(0.2)
    finally:
        c.clear_config()
    alive = c.running() and c.cli_answers()
    ev += [f"alive and answering after 10 opens: {alive}", *tail(c.log.new()),
           "MANUAL part: open the menu while a modal panel is up (an alert of the app's own)."]
    return ("PASS" if ok and alive else "FAIL"), ev


def step6(c):
    """Quit from the menu with tiled windows: frames restored, then exit within about a second."""
    c.write_config("status-item = true\n")
    time.sleep(0.5)
    before, tiled, ready = c.tiled_windows()
    c.log.mark()
    clicked = c.click_menu(r"^Quit")
    took = c.wait_exit(5)
    ok, ev = restored(c, before, "menu quit")
    ev = [f"ready {ready}; tiled frames {tiled}", f"clicked {clicked!r}; exited after {took} s", *ev, *tail(c.log.new())]
    if tiled == before: ev.append("note: the windows were not tiled, so the restore proves little")
    if os.path.lexists(CONFIG): os.remove(CONFIG)
    c.launch()
    return ("PASS" if clicked and took is not None and took <= 2 and ok else "FAIL"), ev


def step7(c):
    """SIGTERM, ctrl-C in a terminal launch, and a second signal during the restore."""
    ev, ok = [], True
    # SIGTERM.
    before, _, _ = c.tiled_windows()
    pid = c.pids()[0] if c.pids() else None
    if pid: os.kill(pid, signal.SIGTERM)
    took = c.wait_exit(5)
    good, lines = restored(c, before, "SIGTERM")
    ev += [f"SIGTERM: exited after {took} s"] + lines
    ok &= took is not None and took <= 2 and good
    # ctrl-C: SIGINT to the foreground process group of a terminal launch.
    before, _, _ = c.tiled_windows()
    c.quit_app()
    out = open("/tmp/gary-wm-check-terminal.log", "w")
    proc = subprocess.Popen([c.bin, "app"], stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
    term = Log("/tmp/gary-wm-check-terminal.log")
    started = term.wait(READY.pattern, 20)
    time.sleep(3)
    os.killpg(proc.pid, signal.SIGINT)
    try:
        proc.wait(5)
        took = "within 5"
    except subprocess.TimeoutExpired:
        proc.kill()
        took = None
    good, lines = restored(c, before, "ctrl-C")
    ev += [f"ctrl-C: ready {started}, exit status {proc.returncode}, exited {took} s"] + lines
    ok &= took is not None and good
    # A second signal during the restore.
    c.tiled_windows()
    c.log.mark()
    pid = c.pids()[0] if c.pids() else None
    if pid:
        os.kill(pid, signal.SIGTERM)
        time.sleep(0.05)
        try: os.kill(pid, signal.SIGTERM)
        except ProcessLookupError: pass
    took = c.wait_exit(5)
    text = c.log.new()
    logged = STOP_WITHOUT_CORE in text or bool(RESTORED.search(text))
    ev += [f"second SIGTERM: exited after {took} s; log has {STOP_WITHOUT_CORE!r}: {STOP_WITHOUT_CORE in text}, "
           f"a restore line: {bool(RESTORED.search(text))}", *tail(text)]
    ok &= took is not None and took <= 3 and logged
    c.launch()
    return ("PASS" if ok else "FAIL"), ev


def step8(c):
    """Logout: the session ends with it, so a person checks."""
    return "MANUAL", ["Log out of the guest (Apple menu > Log Out) with tiled windows; look for the restore, the",
                      "app's exit and no logout hang; log back in and read ~/Library/Logs/gary-wm.log."]


def step9(c):
    """A deliberate panic leaves the stamped panic line in gary-wm.log."""
    if not c.panic_app:
        return "MANUAL", ["Needs a debug build with a deliberate panic: pass --panic-app <bundle in the guest>",
                          "(GARY_WM_PANIC_APP to scripts/vm-check.sh) and the step runs it."]
    c.quit_app()
    c.log.mark()
    sh("open", c.panic_app)
    time.sleep(8)
    text = c.log.new()
    stamped = [l for l in text.splitlines() if PANIC.search(l)]
    sh("pkill", "-f", re.escape(os.path.join(c.panic_app, "Contents", "MacOS")))
    c.launch()
    return ("PASS" if stamped else "FAIL"), ["panic lines:", *stamped[-5:], "log tail:", *tail(text)]


def step10(c):
    """Config edits: in place, atomic save, through a symlink, by retargeting the symlink; each takes effect once."""
    # Each edit sets a new outer gap; the TextEdit window's top then sits that far below the menu bar (its left
    # edge is no measure: another app's window, Finder's or Weather's, may hold the left tile).
    c.ensure_running()
    c.textedit_reset()
    c.open_docs(1, "config")
    os.makedirs(os.path.dirname(CONFIG), exist_ok=True)
    link_target = os.readlink(CONFIG) if os.path.islink(CONFIG) else None
    original = open(CONFIG).read() if os.path.exists(CONFIG) and not link_target else None
    dotfiles = os.path.join(HOME, "gary-wm-check-dotfiles")
    os.makedirs(dotfiles, exist_ok=True)
    ev, ok = [], True

    def config(gap):  # only the gap: every other key keeps its default
        return f"# written by vm-check\n[gaps]\nouter = {gap}\n"

    def write(path, text):
        with open(path, "w") as f: f.write(text)

    def top():  # the topmost TextEdit window's top edge
        frames = c.frames()
        return min(f[1] for f in frames.values()) if frames else None

    base = None  # where a window's top would be with no outer gap: measured at the first config

    def measure(label, gap, change):
        nonlocal ok
        c.log.mark()
        change()
        y = None
        for _ in range(15):
            time.sleep(0.3)
            y = top()
            if y is not None and abs(y - base - gap) <= 1: break
        time.sleep(1)
        reloads = [l for l in c.log.new().splitlines() if RELOAD.search(l)]
        took = y is not None and abs(y - base - gap) <= 1
        ev.append(f"{label}: outer gap {gap}, window top at y={y} (base {base}): {'applied' if took else 'NOT applied'}; "
                  f"{len(reloads)} reload line(s) {reloads[-2:]}")
        ok &= took and len(reloads) <= 1

    if os.path.lexists(CONFIG): os.remove(CONFIG)
    write(CONFIG, config(10))
    time.sleep(2.5)
    first = top()
    base = first - 10 if first is not None else 0
    measure("in place", 20, lambda: write(CONFIG, config(20)))

    def atomic():  # VS Code: write a temporary file next to it, rename over
        write(CONFIG + ".tmp", config(30)); os.replace(CONFIG + ".tmp", CONFIG)
    measure("atomic (VS Code)", 30, atomic)

    def vim():  # vim: rename the original away, write a new file, delete the backup
        os.replace(CONFIG, CONFIG + "~"); write(CONFIG, config(40)); os.remove(CONFIG + "~")
    measure("atomic (vim)", 40, vim)

    first, second = os.path.join(dotfiles, "wm.toml"), os.path.join(dotfiles, "wm-other.toml")
    write(first, config(40))
    write(second, config(60))
    os.remove(CONFIG)
    os.symlink(first, CONFIG)
    time.sleep(2)
    measure("through a dotfiles symlink", 50, lambda: write(first, config(50)))

    def retarget():
        os.symlink(second, CONFIG + ".new"); os.replace(CONFIG + ".new", CONFIG)
    measure("retargeting the symlink", 60, retarget)

    os.remove(CONFIG)
    if link_target: os.symlink(link_target, CONFIG)
    elif original is not None: write(CONFIG, original)
    sh("rm", "-rf", dotfiles)
    time.sleep(2)
    return ("PASS" if ok else "FAIL"), ev


def step11(c):
    """Login item: off and on again (by the menu if it has an item, else by `start-at-login`); a re-login is manual."""
    c.ensure_running()
    link_target = os.readlink(CONFIG) if os.path.islink(CONFIG) else None
    original = open(CONFIG).read() if os.path.exists(CONFIG) and not link_target else None

    def listed():
        code, out = sh("sudo", "-n", "sfltool", "dumpbtm", timeout=30)
        block = [b for b in out.split("\n\n") if c.bundle_id in b]
        enabled = any(re.search(r"(?i)disposition:.*\benabled\b", b) for b in block)
        return enabled, code

    def set_login(on):
        code, items = c.menu_items()
        names = [n.strip() for n in items.split(",")] if code == 0 else []
        item = next((n for n in names if re.search(r"(?i)login", n)), None)
        c.close_menu()
        if item:
            c.click_menu(re.escape(item))
            return f"menu item {item!r}"
        with open(CONFIG, "w") as f: f.write(f"# written by vm-check\nstart-at-login = {'true' if on else 'false'}\n")
        return f"start-at-login = {'true' if on else 'false'}"

    before, code = listed()
    how_off = set_login(False)
    time.sleep(3)
    off, _ = listed()
    how_on = set_login(True)
    time.sleep(3)
    on, _ = listed()
    sh("pkill", "-x", "System Settings")
    if os.path.lexists(CONFIG): os.remove(CONFIG)
    if link_target: os.symlink(link_target, CONFIG)
    elif original is not None:
        with open(CONFIG, "w") as f: f.write(original)
    ev = [f"enabled in sfltool dumpbtm: at first {before}; after {how_off}: {off}; after {how_on}: {on}",
          "MANUAL part: System Settings > General > Login Items, and the setting surviving a re-login."]
    if code != 0: ev.append("sfltool dumpbtm needs passwordless sudo in the guest")
    return ("PASS" if (not off) and on else "FAIL"), ev


def step12(c):
    """Onboarding: close it by its title-bar button, reopen from "Desktop Setup…": shown, in front, focused."""
    c.ensure_running()
    proc = c.process_ref()
    major = int((sh("sw_vers", "-productVersion")[1] or "0").strip().split(".")[0] or 0)
    c.write_config("status-item = true\n")
    time.sleep(0.5)
    try:
        code, items = c.menu_items()
        c.close_menu()
        if major >= 27 and code == 0 and not re.search(r"(?i)desktop setup", items):
            return "PASS", [f"macOS {major}: no Desktop Setup item (macOS 27+ manages Spaces natively); "
                            "the onboarding window cannot be reopened from the menu here.",
                            f"menu: {items[:300]}"]
        if major >= 27 and code == 0:
            return "FAIL", [f"macOS {major}: unexpected Desktop Setup item on macOS 27+",
                            f"menu: {items[:300]}"]
        osa(f'tell application "System Events" to tell {proc} to '
            f'if (count of windows) > 0 then click (first button of window 1 whose subrole is "AXCloseButton")')
        time.sleep(1)
        clicked = c.click_menu(r"(?i)desktop setup")
    finally:
        c.clear_config()
    time.sleep(1.5)
    _, windows = osa(f'tell application "System Events" to tell {proc} to get name of every window')
    _, front = osa(f'tell application "System Events" to get frontmost of {proc}')
    _, main = osa(f'tell application "System Events" to tell {proc} to get value of attribute "AXMain" of window 1')
    shown = bool(windows.strip()) and "error" not in windows.lower()
    ev = [f"clicked {clicked!r}", f"windows: {windows!r}", f"frontmost: {front}", f"window 1 main: {main}"]
    return ("PASS" if clicked and shown and front.strip() == "true" and main.strip() == "true" else "FAIL"), ev


def step13(c):
    """`gary-wm debug events` prints live; `debug ax-close`/`ax-minimize` act; a negative id fails cleanly."""
    c.ensure_running()
    c.textedit_reset()
    c.open_docs(3, "events")
    time.sleep(2)
    lines = []
    proc = subprocess.Popen([c.bin, "debug", "events"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    reader = threading.Thread(target=lambda: lines.extend(iter(proc.stdout.readline, "")), daemon=True)
    reader.start()
    time.sleep(1)
    name = next(iter(sorted(c.frames())), None)
    if name:
        osa(f'tell application "System Events" to tell process "TextEdit" to set position of window {json.dumps(name)} to {{200, 200}}')
        time.sleep(0.7)
        osa(f'tell application "System Events" to tell process "TextEdit" to set size of window {json.dumps(name)} to {{420, 320}}')
        time.sleep(0.7)
        osa(f'tell application "System Events" to tell process "TextEdit" to set value of attribute "AXMinimized" of window {json.dumps(name)} to true')
    time.sleep(2)
    proc.terminate()
    try: proc.wait(3)
    except subprocess.TimeoutExpired: proc.kill()
    ev = [f"debug events printed {len(lines)} line(s):", *[l.rstrip() for l in lines[:8]]]
    ok = len(lines) >= 3
    ids = c.textedit_ids()
    if len(ids) >= 2:
        code, out = c.debug("close", ids[0])
        time.sleep(1.5)
        closed = ids[0] not in [w["id"] for w in (c.state() or {}).get("windows", [])]
        code2, out2 = c.debug("minimize", ids[1])
        time.sleep(1.5)
        mini = any(w["id"] == ids[1] and w.get("minimized") for w in (c.state() or {}).get("windows", []))
        ev += [f"debug close {ids[0]}: exit {code} {out[:120]!r}; gone: {closed}",
               f"debug minimize {ids[1]}: exit {code2} {out2[:120]!r}; minimized: {mini}"]
        ok &= closed and mini
    else:
        ev.append(f"too few TextEdit windows in debug-state: {ids}")
        ok = False
    code, out = c.debug("close", "-5")
    ev.append(f"debug close -5: exit {code} {out[:160]!r}")
    ok &= (code != 0 and ("no such window" in out.lower() or "ax-close -5 failed" in out.lower())) and c.running() and c.cli_answers()
    return ("PASS" if ok else "FAIL"), ev


def step14(c):
    """A flood of window creation and destruction: tiling still converges."""
    c.ensure_running()
    c.textedit_reset()
    c.open_docs(1, "flood")
    c.log.mark()
    sh("open", "-a", "TextEdit")
    time.sleep(1)
    for _ in range(25):
        tool("keys", "45", "cmd")  # Cmd-N
    peak = len(c.frames())
    for _ in range(25):
        tool("keys", KEY["w"], "cmd")  # Cmd-W: an untouched new document closes without asking
    converged, ev = False, [f"{peak} TextEdit windows at the peak"]
    for attempt in range(8):
        time.sleep(1.5)
        a = c.state()
        time.sleep(1.5)
        b = c.state()
        if a is None or b is None: break
        live = {w["id"]: w.get("live-frame") for w in b["windows"] if w.get("bundle-id") == TEXTEDIT and w.get("normal")}
        stable = live == {w["id"]: w.get("live-frame") for w in a["windows"] if w.get("bundle-id") == TEXTEDIT and w.get("normal")}
        actual = len(c.frames())
        ev = [f"{peak} TextEdit windows at the peak", f"attempt {attempt + 1}: TextEdit windows {actual} on screen, "
              f"{len(live)} in debug-state, stable {stable}"]
        if stable and len(live) == actual and not b.get("animating"):
            converged = True
            break
    drops = [l for l in c.log.new().splitlines() if DROP.search(l)]
    ev += [f"drop lines: {len(drops)}", *drops[-3:]]
    return ("PASS" if converged else "FAIL"), ev


def step15(c):
    """Cmd-W during a drag and after a click: focus moves on to a remaining window."""
    # A drag does not make the dragged window key, so Cmd-W during it closes the key window, whichever that
    # is; after a click the clicked window is key and is the one that closes.
    c.ensure_running()
    ev, ok = [], True
    for how in ("during a drag", "after a click"):
        c.textedit_reset()
        c.open_docs(3, "refocus")
        time.sleep(2)
        frames = c.frames()
        if len(frames) < 2:
            return "FAIL", [f"only {len(frames)} TextEdit window(s)"]
        sh("open", "-a", "TextEdit")
        time.sleep(1)
        # The lowest window, then the leftmost: the top right of the screen holds notification banners (the
        # login-item step leaves "Background Items Added"), and a click on one opens System Settings.
        # Not the key window: a click on it would change nothing.
        _, key = osa('tell application "System Events" to tell process "TextEdit" to get name of window 1')
        name, (x, y, w, h) = min(((n, f) for n, f in frames.items() if n != key.strip()) or frames.items(),
                                 key=lambda kv: (-kv[1][1], kv[1][0]))
        title = (x + w * 0.75, y + 12)  # right of the title text, which opens a popover when clicked
        if how == "during a drag":
            drag = subprocess.Popen([ensure_tool("drag"), *map(str, [*title, title[0] + 80, title[1] + 40, 1200])])
            time.sleep(0.8)
            tool("keys", KEY["w"], "cmd")
            drag.wait(10)
        else:
            # In the text, not the title bar: a click on a document's title opens its rename popover.
            tool("click", str(x + w / 2), str(y + h / 2), "click")
            time.sleep(0.5)
            tool("keys", KEY["w"], "cmd")
        time.sleep(2)
        s = c.state() or {}
        focused = s.get("focused")
        remaining = c.frames()
        ids = c.textedit_ids()
        _, front = osa('tell application "System Events" to get name of first process whose frontmost is true')
        _, front_window = osa('tell application "System Events" to tell process "TextEdit" to get name of window 1')
        # During a drag, macOS may hold Cmd-W until the mouse is up or drop it; either is the system's, not
        # gary-wm's, so the drag case asks only that nothing but the key window closed and focus stayed sound.
        closed = len(frames) - len(remaining)
        right_one = (closed in (0, 1)) if how == "during a drag" else (closed == 1 and name not in remaining)
        good = right_one and focused in ids and front.strip() == "TextEdit"
        ok &= good
        ev += [f"{how}: {len(frames)} windows, {len(remaining)} left {sorted(remaining)}; "
               f"{'clicked' if how == 'after a click' else 'dragged'} {name!r} closed: {name not in remaining}",
               f"  gary-wm focused {focused} (TextEdit ids {ids}); frontmost app {front!r}, its window 1 {front_window!r}"]
    return ("PASS" if ok else "FAIL"), ev


# Borders, themes, appearance, triggers, deprecated keys, subscribe.

HOOK = "/tmp/gary-wm-check-hook.sh"
HOOK_LOG = "/tmp/gary-wm-check-hooks.log"
EVENTS = ["startup", "workspace-changing", "workspace-changed", "focus-changed", "focused-display-changed",
          "mode-changed", "display-changed", "theme-changed"]
BORDERS = ("[borders]\nenabled = true\nwidth = 6\nactive-width = 10\n"
           "active-color = '#ff0000'\ninactive-color = '#0000ff'\n")
THEMES = ("\n[themes.night]\nactive-color = '#112233'\ninactive-color = '#44556680'\n"
          "\n[themes.paper]\nactive-color = '#ffeedd'\nactive-width = 3\n")


def install_hook():
    """A script that appends its first argument and its GARY_WM_ environment to HOOK_LOG, one atomic block per run."""
    with open(HOOK, "w") as f:
        f.write('#!/bin/sh\nblock=$(printf "== %s\\n" "$1"; env | grep "^GARY_WM_" | sort)\nprintf "%s\\n" "$block" >> ' + HOOK_LOG + "\n")
    os.chmod(HOOK, 0o755)
    if os.path.exists(HOOK_LOG): os.remove(HOOK_LOG)


def hook_runs():
    """[(label, {GARY_WM_ variable: value})] in the order they ran."""
    if not os.path.exists(HOOK_LOG): return []
    runs = []
    for line in open(HOOK_LOG).read().splitlines():
        if line.startswith("== "): runs.append((line[3:].strip(), {}))
        elif "=" in line and runs:
            k, v = line.split("=", 1)
            runs[-1][1][k] = v
    return runs


def hooks_config(events=EVENTS):
    return "\n[hooks]\n" + "".join(f"{e} = 'exec-and-forget {HOOK} {e}'\n" for e in events)


def theme_json(c):
    code, out = c.cli("theme", "--json")
    try: return json.loads(out) if code == 0 else None
    except ValueError: return None


def set_dark(on):
    osa('tell application "System Events" to tell appearance preferences to set dark mode to '
        + ("true" if on else "false"))


def ring_widths(c):
    """Each visible TextEdit window's border width as gary-wm draws it, from the window list: either one
    ring window or the four SkyLight edge windows (top, bottom, left, right) hugging the target window by
    the same width `d` on every side (None: no matching border). And the focused window's id."""
    s = c.state() or {}
    wins = {w["id"]: w.get("live-frame") for w in s.get("windows", [])
            if w.get("bundle-id") == TEXTEDIT and w.get("normal") and not w.get("minimized") and not w.get("hidden")}
    pid = (c.pids() or [0])[0]
    code, out = tool("windows", str(pid))
    try: mine = json.loads(out) if code == 0 else []
    except ValueError: mine = []
    result = {}
    for wid, f in wins.items():
        found = None
        if f:
            x, y, w, h = f
            # Single-window ring fallback
            for b in mine:
                d = x - b["x"]
                if 0.5 <= d <= 40 and abs((y - b["y"]) - d) <= 1.5 and abs(b["w"] - (w + 2 * d)) <= 3 \
                        and abs(b["h"] - (h + 2 * d)) <= 3:
                    found = round(d, 1)
                    break
            # Four-edge SkyLight border windows (top, bottom, left, right)
            if found is None:
                for top in mine:
                    d = x - top["x"]
                    if not (0.5 <= d <= 40 and abs((y - top["y"]) - d) <= 1.5 and abs(top["w"] - (w + 2 * d)) <= 3):
                        continue
                    has_bottom = any(
                        abs(b["x"] - (x - d)) <= 1.5 and abs((b["y"] + b["h"]) - (y + h + d)) <= 1.5
                        and abs(b["w"] - (w + 2 * d)) <= 3
                        for b in mine
                    )
                    has_left = any(
                        abs(b["x"] - (x - d)) <= 1.5 and abs(b["w"] - d) <= 1.5
                        and b["y"] >= y - d - 1.5 and (b["y"] + b["h"]) <= y + h + d + 1.5
                        for b in mine
                    )
                    has_right = any(
                        abs(b["x"] - (x + w)) <= 1.5 and abs(b["w"] - d) <= 1.5
                        and b["y"] >= y - d - 1.5 and (b["y"] + b["h"]) <= y + h + d + 1.5
                        for b in mine
                    )
                    if has_bottom and has_left and has_right:
                        found = round(d, 1)
                        break
        result[wid] = found
    return result, s.get("focused")


def near(a, b, within=1.5):
    return a is not None and abs(a - b) <= within


def verdict(checks):
    """checks: [(label, ok, detail)] -> (PASS or FAIL, evidence lines)."""
    ev = [f"{'ok  ' if ok else 'BAD '} {label}: {detail}" for label, ok, detail in checks]
    return ("PASS" if all(ok for _, ok, _ in checks) else "FAIL"), ev


def step16(c):
    """Borders: a ring round each window, the focused one wider; `exclude-apps` and `enabled = false` remove them."""
    c.ensure_running()
    c.textedit_reset()
    checks = []
    code, out = c.write_config(BORDERS)
    checks.append(("reload", code == 0, f"exit {code} {out[:160]!r}"))
    c.open_docs(2, "border")
    time.sleep(2)
    widths, focused = ring_widths(c)
    active_ok = focused in widths and near(widths[focused], 10)
    others_ok = all(near(v, 6) for k, v in widths.items() if k != focused)
    checks.append(("width 6, active-width 10", len(widths) == 2 and active_ok and others_ok,
                   f"focused {focused}, ring widths by window {widths}"))
    t = theme_json(c) or {}
    resolved = t.get("resolved", {})
    checks.append(("colours as resolved", resolved.get("active-color") == "#ff0000ff"
                   and resolved.get("inactive-color") == "#0000ffff", f"theme --json resolved {resolved}"))
    c.write_config(BORDERS + "exclude-apps = ['com.apple.TextEdit']\n")
    time.sleep(1.5)
    widths, _ = ring_widths(c)
    checks.append(("exclude-apps", widths and all(v is None for v in widths.values()), f"ring widths {widths}"))
    c.write_config(BORDERS.replace("enabled = true", "enabled = false"))
    time.sleep(1.5)
    widths, _ = ring_widths(c)
    checks.append(("enabled = false", widths and all(v is None for v in widths.values()), f"ring widths {widths}"))
    c.write_config(BORDERS)
    time.sleep(1.5)
    widths, _ = ring_widths(c)
    checks.append(("enabled again", widths and all(v is not None for v in widths.values()), f"ring widths {widths}"))
    c.clear_config()
    result, ev = verdict(checks)
    ev.append("MANUAL part: the colours on screen (red round the focused window, blue round the other). The checker "
              "reads them from `theme --json` only: capturing window contents has wedged this guest's WindowServer.")
    return result, ev


def step17(c):
    """Theme commands: list-themes, theme <name>/auto/set/unset/--json, with their errors."""
    c.ensure_running()
    c.textedit_reset()
    c.write_config(BORDERS + THEMES)
    c.open_docs(2, "theme")
    time.sleep(1.5)
    checks = []

    def run(*args):
        code, out = c.cli(*args)
        return code, out

    code, out = run("list-themes")
    checks.append(("list-themes", code == 0 and out.split() == ["night", "paper"], f"exit {code} {out!r}"))
    code, out = run("list-themes", "--json")
    try: names = json.loads(out)
    except ValueError: names = None
    checks.append(("list-themes --json", names == ["night", "paper"], f"exit {code} {out!r}"))
    t = theme_json(c) or {}
    checks.append(("theme --json at first", t.get("selection") == "auto" and t.get("theme") is None,
                   json.dumps(t)[:300]))
    code, out = run("theme", "night")
    t = theme_json(c) or {}
    checks.append(("theme night", code == 0 and t.get("theme") == "night" and t.get("selection") == "night"
                   and t.get("resolved", {}).get("active-color") == "#112233ff"
                   and t.get("sources", {}).get("active-color") == "theme:night",
                   f"exit {code} {out!r}; {json.dumps(t)[:300]}"))
    code, out = run("theme", "set", "width", "7")
    time.sleep(1)
    t = theme_json(c) or {}
    widths, focused = ring_widths(c)
    checks.append(("theme set width 7", code == 0 and t.get("overrides") == {"width": 7}
                   and t.get("sources", {}).get("width") == "override"
                   and all(near(v, 7) for k, v in widths.items() if k != focused) and near(widths.get(focused), 10),
                   f"exit {code} {out!r}; overrides {t.get('overrides')}; rings {widths} (focused {focused})"))
    code, out = run("theme", "set", "active-color", "nonsense")
    checks.append(("theme set with a bad colour is refused", code != 0, f"exit {code} {out!r}"))
    code, out = run("theme", "unset", "width")
    code2, out2 = run("theme", "unset", "width")
    t = theme_json(c) or {}
    checks.append(("theme unset width, twice", code == 0 and not t.get("overrides") and "nothing to do" in out2.lower(),
                   f"exit {code} {out!r}; again: exit {code2} {out2!r}; overrides {t.get('overrides')}"))
    run("theme", "set", "active-width", "2")
    run("theme", "set", "inactive-color", "accent/0.5")
    code, out = run("theme", "unset", "--all")
    t = theme_json(c) or {}
    checks.append(("theme unset --all", code == 0 and not t.get("overrides"), f"exit {code} {out!r}; {t.get('overrides')}"))
    code, out = run("theme", "auto")
    code2, out2 = run("theme", "auto")
    t = theme_json(c) or {}
    checks.append(("theme auto, twice", code == 0 and t.get("selection") == "auto" and "nothing to do" in out2.lower(),
                   f"exit {code} {out!r}; again: exit {code2} {out2!r}"))
    code, out = run("theme", "bogus")
    checks.append(("an unknown theme is refused with the names", code != 0 and "night" in out and "paper" in out,
                   f"exit {code} {out!r}"))
    c.clear_config()
    return verdict(checks)


def step18(c):
    """The appearance: [theme] light/dark follows macOS; theme-changed runs with the documented environment."""
    c.ensure_running()
    c.textedit_reset()
    set_dark(False)
    time.sleep(2)
    install_hook()
    c.write_config(BORDERS + THEMES + "\n[theme]\nlight = 'paper'\ndark = 'night'\n" + hooks_config(["theme-changed"]))
    c.open_docs(2, "appearance")
    time.sleep(2)
    checks = []
    t = theme_json(c) or {}
    _, accent_pref = sh("defaults", "read", "-g", "AppleAccentColor")
    checks.append(("light: paper", t.get("appearance") == "light" and t.get("theme") == "paper", json.dumps(t)[:300]))
    before = len(hook_runs())
    set_dark(True)
    time.sleep(3)
    t = theme_json(c) or {}
    runs = hook_runs()[before:]
    env = runs[-1][1] if runs else {}
    resolved = t.get("resolved", {})
    checks.append(("dark: night", t.get("appearance") == "dark" and t.get("theme") == "night", json.dumps(t)[:300]))
    want = {"GARY_WM_THEME": "night", "GARY_WM_PREV_THEME": "paper", "GARY_WM_APPEARANCE": "dark",
            "GARY_WM_THEME_REASON": "appearance", "GARY_WM_THEME_ACTIVE_COLOR": resolved.get("active-color"),
            "GARY_WM_THEME_INACTIVE_COLOR": resolved.get("inactive-color"), "GARY_WM_ACCENT": t.get("accent")}
    wrong = {k: (env.get(k), v) for k, v in want.items() if env.get(k) != v}
    checks.append(("theme-changed ran once with the new look", len(runs) == 1 and not wrong
                   and "GARY_WM_THEME_WIDTH" in env and "GARY_WM_THEME_ACTIVE_WIDTH" in env,
                   f"{len(runs)} run(s); environment {env}; differs (got, want) {wrong}"))
    widths, focused = ring_widths(c)
    checks.append(("borders still drawn", widths and all(v is not None for v in widths.values()), f"rings {widths}"))
    before = len(hook_runs())
    set_dark(False)
    time.sleep(3)
    t = theme_json(c) or {}
    runs = hook_runs()[before:]
    env = runs[-1][1] if runs else {}
    checks.append(("light again: paper", t.get("theme") == "paper" and len(runs) == 1
                   and env.get("GARY_WM_THEME") == "paper" and env.get("GARY_WM_PREV_THEME") == "night",
                   f"{json.dumps(t)[:200]}; {len(runs)} run(s) {env}"))
    c.clear_config()
    result, ev = verdict(checks)
    ev.append(f"accent: theme --json says {t.get('accent')!r}; AppleAccentColor is "
              f"{accent_pref!r} (absent means Multicolor)")
    return result, ev


def step19(c):
    """Triggers: a bound name runs its commands with GARY_WM_TRIGGER_*; an unbound one answers; a loop stops."""
    c.ensure_running()
    install_hook()
    c.write_config(BORDERS + THEMES + "\n[triggers]\n"
                   f"check-bound = 'exec-and-forget {HOOK} trigger'\n"
                   "check-theme = ['theme night']\n"
                   "check-loop = 'trigger check-loop'\n")
    time.sleep(1)
    checks = []
    code, out = c.cli("trigger", "check-bound", "STATUS=failed", "project=docs a=b")
    time.sleep(1.5)
    runs = hook_runs()
    env = runs[-1][1] if runs else {}
    checks.append(("bound: its command ran", code == 0 and env.get("GARY_WM_TRIGGER") == "check-bound"
                   and env.get("GARY_WM_TRIGGER_STATUS") == "failed" and env.get("GARY_WM_TRIGGER_PROJECT") == "docs a=b",
                   f"exit {code} {out!r}; environment {env}"))
    code, out = c.cli("trigger", "check-unbound")
    checks.append(("unbound: ok, no commands bound", code == 0 and "no commands bound" in out, f"exit {code} {out!r}"))
    code, out = c.cli("trigger", "check-theme")
    time.sleep(0.5)
    t = theme_json(c) or {}
    checks.append(("a trigger runs a gary-wm command", code == 0 and t.get("selection") == "night",
                   f"exit {code} {out!r}; selection {t.get('selection')}"))
    c.log.mark()
    code, out = c.cli("trigger", "check-loop", timeout=10)
    time.sleep(2)
    lines = [l for l in c.log.new().splitlines() if re.search(r"(?i)trigger", l)]
    checks.append(("a trigger that sends itself stops", c.cli_answers() and 0 < len(lines) <= 5,
                   f"exit {code} {out!r}; {len(lines)} log line(s) {lines[-2:]}"))
    code, out = c.cli("trigger", "check-bound", "1bad=x")
    code2, out2 = c.cli("trigger", "check-bound", "key=1", "KEY=2")
    checks.append(("bad and duplicate keys are refused", code != 0 and code2 != 0,
                   f"1bad: exit {code} {out!r}; key/KEY: exit {code2} {out2!r}"))
    c.clear_config()
    return verdict(checks)


def step20(c):
    """Removed config keys load: each ignored with its warning, a rule with a removed selector skipped."""
    c.ensure_running()
    c.textedit_reset()
    removed = ("follow-space-order = true\n\n[gaps]\nouter = 30\n\n[master]\nratio = 0.5\n\n[scrolling]\n"
               "column-width = 0.5\n\n[focus-follows-mouse]\nenabled = true\n\n[drag]\nsplit-trigger = 'edge'\n"
               "\n[[rules]]\napp-name = 'TextEdit'\nrun = 'layout floating'\n")
    code, out = c.write_config(removed)
    time.sleep(1)
    c.open_docs(1, "removed")
    time.sleep(2)
    _, doctor = c.cli("doctor", timeout=20)
    warnings = [l.strip() for l in (out + "\n" + doctor).splitlines() if "no longer supported" in l]
    names = ["follow-space-order", "master", "scrolling", "focus-follows-mouse", "split-trigger", "rule is skipped"]
    missing = [n for n in names if not any(n in w for w in warnings)]
    frames = c.frames()
    x = min((f[0] for f in frames.values()), default=None)
    checks = [("reload", code == 0, f"exit {code} {out[:300]!r}"),
              ("one warning per removed key", not missing, f"missing {missing}; warnings {sorted(set(warnings))}"),
              ("kept keys still apply, the rule is skipped (window tiled at x = 30)", near(x, 30), f"frames {frames}"),
              ("still answering", c.cli_answers(), "")]
    c.clear_config()
    return verdict(checks)


def step21(c):
    """subscribe: the stream's lines match the hooks' runs; head -1 ends it; bad arguments are refused."""
    c.ensure_running()
    c.textedit_reset()
    set_dark(False)
    install_hook()
    c.write_config(BORDERS + THEMES + "\n[theme]\nlight = 'paper'\ndark = 'night'\n"
                   + "\n[mode.main]\n\n[mode.check]\nesc = 'mode main'\n"
                   + f"\n[triggers]\ncheck-bound = 'exec-and-forget {HOOK} trigger'\n" + hooks_config())
    c.open_docs(2, "subscribe")
    time.sleep(2)
    if os.path.exists(HOOK_LOG): os.remove(HOOK_LOG)
    lines = []
    proc = subprocess.Popen([c.bin, "subscribe"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    threading.Thread(target=lambda: lines.extend(iter(proc.stdout.readline, "")), daemon=True).start()
    time.sleep(2)
    initial_count = len(lines)
    for args, wait in ((["workspace", "2"], 1.5), (["workspace", "1"], 1.5), (["focus", "left"], 1),
                       (["focus", "right"], 1), (["mode", "check"], 1), (["mode", "main"], 1),
                       (["trigger", "check-bound", "K=v"], 1.5)):
        c.cli(*args)
        time.sleep(wait)
    set_dark(True)
    time.sleep(3)
    set_dark(False)
    time.sleep(3)
    proc.terminate()
    try: proc.wait(3)
    except subprocess.TimeoutExpired: proc.kill()
    parsed, other = [], []
    for l in lines:
        try: parsed.append(json.loads(l))
        except ValueError: other.append(l.rstrip())
    initial = [p for p in parsed if p.get("_initial") == "true"]
    events = [p for p in parsed if p.get("_initial") != "true"]
    # What each hook run says, as a notice: the GARY_WM_ variables without the prefix, lower case, - for _.
    expected = []
    for label, env in hook_runs():
        event = "trigger" if label == "trigger" else label
        expected.append({"_event": event, **{k.removeprefix("GARY_WM_").lower().replace("_", "-"): v for k, v in env.items()}})
    unmatched_hooks = [e for e in expected if e not in events]
    unmatched_lines = [e for e in events if e not in expected]
    kinds = sorted({e["_event"] for e in events})
    checks = [("initial lines", len(initial) >= 5 and initial_count >= len(initial),
               f"{len(initial)}: {[i.get('_event') for i in initial]}"),
              ("every hook run has its line, every line its hook run", not unmatched_hooks and not unmatched_lines,
               f"{len(expected)} hook runs, {len(events)} lines ({kinds}); hook runs without a line "
               f"{unmatched_hooks[:3]}; lines without a hook run {unmatched_lines[:3]}"),
              ("the events seen", {"workspace-changed", "mode-changed", "trigger", "theme-changed",
                                   "focus-changed"} <= set(kinds), f"{kinds}")]
    code, out = sh("/bin/sh", "-c", f"'{c.bin}' subscribe | head -1", timeout=10)
    checks.append(("subscribe | head -1 ends", code == 0, f"exit {code} {out!r}"))
    code, out = c.cli("subscribe", "nonsense", timeout=5)
    checks.append(("an unknown event is refused with the names", code not in (0, None) and "workspace-changed" in out,
                   f"exit {code} {out[:200]!r}"))
    code, out = c.cli("subscribe", "--all", "mode-changed", timeout=5)
    checks.append(("--all with names is refused", code not in (0, None), f"exit {code} {out[:200]!r}"))
    quiet = []
    proc = subprocess.Popen([c.bin, "subscribe", "--no-send-initial", "mode-changed"], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True)
    threading.Thread(target=lambda: quiet.extend(iter(proc.stdout.readline, "")), daemon=True).start()
    time.sleep(1.5)
    c.cli("mode", "check")
    time.sleep(1)
    c.cli("mode", "main")
    time.sleep(1)
    proc.terminate()
    try: proc.wait(3)
    except subprocess.TimeoutExpired: proc.kill()
    quiet_events = [json.loads(l) for l in quiet if l.startswith("{")]
    checks.append(("--no-send-initial, one event", quiet_events and all(q.get("_initial") != "true" and
                   q.get("_event") == "mode-changed" for q in quiet_events), f"{[l.rstrip() for l in quiet]}"))
    c.clear_config()
    result, ev = verdict(checks)
    ev.append(f"lines that are not JSON (the status line, if the CLI prints one): {other[:3]}")
    return result, ev


def step22(c):
    """Virtual workspaces: doctor, 2 pt corner parking + covers, empty-workspace Finder focus, SIGKILL watchdog, restart continuity."""
    c.ensure_running()
    c.textedit_reset()
    c.clear_config()
    checks = []

    code, doc = c.cli("doctor", timeout=20)
    checks.append(("doctor clean (0 errors)", code == 0 and "0 errors" in doc and "all 6 SkyLight/HIServices SPI symbols resolved" in doc,
                   f"exit {code}; {doc[:300]!r}"))

    c.open_docs(2, "vws")
    time.sleep(2)
    ws1_frames = c.frames()
    ws1_ids = c.textedit_ids()
    checks.append(("2 TextEdit windows tiled on ws 1", len(ws1_frames) == 2 and len(ws1_ids) == 2,
                   f"frames {ws1_frames}, ids {ws1_ids}"))

    c.cli("workspace", "2")
    time.sleep(1.5)
    parked_frames = c.frames()
    pid = (c.pids() or [0])[0]
    wcode, wout = tool("windows", str(pid))
    try:
        own_wins = json.loads(wout) if wcode == 0 else []
    except ValueError:
        own_wins = []
    # Parked windows move off-screen to a 2 pt corner sliver (different origin from tiled ws1_frames),
    # and SkyLight cover windows exist at level 18 (or small corner strips).
    moved_off = (len(parked_frames) == 2 and all(
        k in ws1_frames and (abs(parked_frames[k][0] - ws1_frames[k][0]) > 100 or abs(parked_frames[k][1] - ws1_frames[k][1]) > 100)
        for k in parked_frames
    ))
    cover_wins = [w for w in own_wins if w.get("layer") == 18]
    checks.append(("switch to ws 2 parks ws 1 windows off-screen", moved_off,
                   f"ws1 {ws1_frames} -> ws2 {parked_frames}"))
    checks.append(("SkyLight corner cover window(s) shown at layer 18", len(cover_wins) >= 1,
                   f"layer-18 covers: {cover_wins}"))

    # Switch back to ws 1: windows unpark back to tiled frames and covers clear.
    c.cli("workspace", "1")
    time.sleep(1.5)
    restored_ws1 = c.frames()
    wcode2, wout2 = tool("windows", str(pid))
    try:
        own_wins2 = json.loads(wout2) if wcode2 == 0 else []
    except ValueError:
        own_wins2 = []
    covers_after = [w for w in own_wins2 if w.get("layer") == 18]
    checks.append(("switch back to ws 1 unparks windows and clears covers",
                   same(ws1_frames, restored_ws1, within=8) and len(covers_after) == 0,
                   f"restored {restored_ws1}; covers_after {covers_after}"))

    # SIGKILL watchdog rescue: switch to ws 2 (ws 1 parked), kill -9 daemon, verify watchdog rescues windows on-screen.
    c.cli("workspace", "2")
    time.sleep(1.5)
    journal = os.path.join(HOME, "Library", "Application Support", "gary-wm", "journal.json")
    journal_before = os.path.exists(journal)
    daemon_pids = [int(p) for p in sh("pgrep", "-x", "gary-wm-daemon")[1].split()] if sh("pgrep", "-x", "gary-wm-daemon")[0] == 0 else []
    # Exclude the --recover-parked watchdog child; kill only the main daemon!
    _, ps_out = sh("ps", "-eo", "pid=,args=")
    main_pids = [int(l.split()[0]) for l in ps_out.splitlines() if "gary-wm-daemon" in l and "--recover-parked" not in l]
    for mp in main_pids:
        try: os.kill(mp, signal.SIGKILL)
        except ProcessLookupError: pass
    time.sleep(4)
    rescued = c.frames()
    # Both TextEdit windows must be rescued back on-screen (not at parked_frames off-screen corner).
    rescued_ok = (len(rescued) == 2 and all(
        k in parked_frames and (abs(rescued[k][0] - parked_frames[k][0]) > 100 or abs(rescued[k][1] - parked_frames[k][1]) > 100)
        for k in rescued
    ))
    checks.append(("SIGKILL watchdog rescues parked windows on-screen",
                   journal_before and bool(main_pids) and rescued_ok,
                   f"journal_before={journal_before}, killed={main_pids}, parked={parked_frames}, rescued={rescued}"))

    # Relaunch cleanly and verify virtual workspace continuity across enable off/on and journal-backed restart.
    ready = c.launch()
    time.sleep(2)
    ids = c.textedit_ids()
    cont_ok = False
    cont_detail = f"ready={ready}, ids={ids}"
    if ready and len(ids) >= 2:
        c.cli("move-window-to-workspace", "--window-id", str(ids[1]), "2")
        time.sleep(1.5)
        before_restart = {w["id"]: w.get("workspace") for w in (c.state() or {}).get("windows", []) if w["id"] in ids[:2]}
        # 1. enable off -> enable on preserves in-memory workspace assignments.
        c.cli("enable", "off")
        time.sleep(1)
        c.cli("enable", "on")
        time.sleep(1.5)
        after_toggle = {w["id"]: w.get("workspace") for w in (c.state() or {}).get("windows", []) if w["id"] in ids[:2]}
        # 2. A surviving journal.json preserves virtual workspace assignments across daemon restart.
        saved_journal = open(journal, "rb").read() if os.path.exists(journal) else None
        c.quit_app()
        if saved_journal is not None:
            with open(journal, "wb") as jf:
                jf.write(saved_journal)
        ready2 = c.launch()
        time.sleep(2.5)
        after_restart = {w["id"]: w.get("workspace") for w in (c.state() or {}).get("windows", []) if w["id"] in ids[:2]}
        cont_ok = (ready2 and saved_journal is not None and before_restart == after_toggle == after_restart
                   and len(set(after_restart.values())) == 2)
        cont_detail = f"before={before_restart}, toggle={after_toggle}, restart={after_restart}, ready2={ready2}"
    checks.append(("restart preserves virtual workspace assignments", cont_ok, cont_detail))

    c.cli("workspace", "1")
    c.textedit_reset()
    return verdict(checks)


STEPS = [step1, step2, step3, step5, step6, step7, step8, step9, step10, step11, step12, step13, step14, step15,
         step16, step17, step18, step19, step20, step21, step22]


def parse_steps(text):
    chosen = set()
    for part in text.split(","):
        if "-" in part:
            a, b = part.split("-")
            chosen.update(range(int(a), int(b) + 1))
        elif part:
            chosen.add(int(part))
    return sorted(n for n in chosen if 1 <= n <= len(STEPS))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--app", default=os.path.join(HOME, "Applications", "GaryWM.app"))
    parser.add_argument("--steps", default=f"1-{len(STEPS)}")
    parser.add_argument("--json")
    parser.add_argument("--panic-app")
    args = parser.parse_args()
    if not in_vm():
        print("refusing: not inside a virtual machine", file=sys.stderr)
        return 97
    c = Checker(args.app, args.panic_app)
    # A run cut short leaves one of the checker's own configs behind (no bindings, so alt-2 types a
    # character); start from the defaults instead. A config of the guest's own is left alone.
    if os.path.isfile(CONFIG) and not os.path.islink(CONFIG):
        with open(CONFIG) as f: leftover = f.read()
        if leftover.startswith("# written by vm-check") or re.fullmatch(r"start-at-login = (true|false)\n", leftover):
            os.remove(CONFIG)
            time.sleep(2)
    print(f"app: {args.app}")
    results = []
    for n in parse_steps(args.steps):
        step = STEPS[n - 1]
        started = time.time()
        try:
            verdict, evidence = step(c)
        except Exception as e:  # a broken step fails, and the rest still run
            verdict, evidence = "FAIL", [f"the check itself raised {type(e).__name__}: {e}"]
        took = time.time() - started
        print(f"\n[{verdict}] step {n}: {step.__doc__.splitlines()[0]} ({took:.1f} s)")
        for line in evidence: print(f"    {line}")
        results.append({"step": n, "title": step.__doc__.splitlines()[0], "verdict": verdict,
                        "evidence": evidence, "seconds": round(took, 1)})
        sys.stdout.flush()
    counts = {v: sum(r["verdict"] == v for r in results) for v in ("PASS", "FAIL", "MANUAL")}
    print(f"\n{counts['PASS']} passed, {counts['FAIL']} failed, {counts['MANUAL']} for a person")
    if args.json:
        with open(args.json, "w") as f: json.dump({"app": args.app, "results": results}, f, indent=2)
    return 1 if counts["FAIL"] else 0


if __name__ == "__main__":
    sys.exit(main())

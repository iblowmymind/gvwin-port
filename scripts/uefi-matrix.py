#!/usr/bin/env python3
"""Battle-test the bare-metal build in QEMU across many machine configurations.

    scripts/uefi-matrix.py [--efi PATH] [--jobs N] [--only SUBSTRING ...] [--list]

Each case boots OVMF into the UEFI shell, which runs gvwin-uefi.efi from a startup.nsh, and
drives the guest over QMP:

* input: --inputtest on many USB host controllers (xHCI, EHCI, UHCI, OHCI), USB hubs, several
  keyboards and mice, tablets, PS/2, boot media on USB storage, machine types, processors,
  memory sizes and display adapters; keys and mouse events are injected into each device
  and checked against the events the program reports; hot-unplug / hot-plug cycles; event
  floods; the checkpoint watchdog read off screenshots; afterwards the firmware's own
  keyboard must work again (the devices were given back);
* network: --nettest against a NetHub stand-in on the host across network cards (virtio,
  e1000 family, rtl8139, pcnet, ne2k, vmxnet3, eepro100), several cards, no DHCP, a refused
  connection, a hub that closes, a link that goes down and comes back (reconnection);
* first boot: unpacking gvwin-data.tar.xz onto a real FAT32 partition (complete, truncated,
  damaged, then complete again), checked file by file afterwards with mtools.

Needs qemu-system-x86_64, OVMF (/usr/share/OVMF), the iPXE EFI ROMs, mtools and dosfstools.
Runs under TCG (no KVM needed); a full run takes a while.
"""
import argparse
import concurrent.futures as cf
import hashlib
import json
import lzma
import os
import random
import re
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import traceback

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OVMF_CODE = "/usr/share/OVMF/OVMF_CODE_4M.fd"
OVMF_VARS = "/usr/share/OVMF/OVMF_VARS_4M.fd"
ANSI = re.compile(rb"\x1b\[[0-9;=?]*[a-zA-Z]")
EVENT = re.compile(r"^input: (\w+) \{ (.*) \}$", re.M)
PROMPT = re.compile(r"FS\d+:\\>")
SLOW = float(os.environ.get("MATRIX_SLOW", "1"))  # multiply timeouts on slow hosts

# qcode -> (set-1 scan, E0)
SCANS = {
    "a": (0x1E, False), "b": (0x30, False), "c": (0x2E, False), "q": (0x10, False),
    "z": (0x2C, False), "1": (0x02, False), "0": (0x0B, False), "shift": (0x2A, False),
    "shift_r": (0x36, False), "ctrl": (0x1D, False), "ctrl_r": (0x1D, True),
    "alt": (0x38, False), "alt_r": (0x38, True), "caps_lock": (0x3A, False),
    "ret": (0x1C, False), "esc": (0x01, False), "spc": (0x39, False), "tab": (0x0F, False),
    "up": (0x48, True), "down": (0x50, True), "left": (0x4B, True), "right": (0x4D, True),
    "delete": (0x53, True), "insert": (0x52, True), "home": (0x47, True), "end": (0x4F, True),
    "pgup": (0x49, True), "pgdn": (0x51, True), "kp_1": (0x4F, False), "kp_enter": (0x1C, True),
    "kp_divide": (0x35, True), "f1": (0x3B, False), "f10": (0x44, False), "f11": (0x57, False),
    "f12": (0x58, False), "backspace": (0x0E, False), "minus": (0x0C, False),
    "slash": (0x35, False), "backslash": (0x2B, False), "grave_accent": (0x29, False),
}
KEYSET = ["a", "shift", "b", "c", "ctrl", "up", "delete", "kp_1", "f12", "alt_r", "caps_lock",
          "spc", "ret", "kp_enter", "kp_divide", "ctrl_r", "home", "pgdn", "backslash", "f1"]


class Fail(Exception):
    pass


def check(cond, what):
    if not cond:
        raise Fail(what)


# ------------------------------------------------------------------------------------ the VM

class VM:
    def __init__(self, name, work, efi, args, startup, files=None, image=None, esp_usb=None):
        self.name, self.work, self.args = name, work, args
        self.serial = os.path.join(work, "serial.log")
        self.qmp_path = os.path.join(work, "qmp.sock")
        self.esp = os.path.join(work, "esp")
        self.image = image
        self.esp_usb = esp_usb
        os.makedirs(self.esp, exist_ok=True)
        shutil.copy(efi, os.path.join(self.esp, "gvwin.efi"))
        with open(os.path.join(self.esp, "startup.nsh"), "w", newline="") as f:
            f.write("".join(line + "\r\n" for line in ["fs0:"] + startup))
        for name_, data in (files or {}).items():
            with open(os.path.join(self.esp, name_), "wb") as f:
                f.write(data)
        self.vars = os.path.join(work, "vars.fd")
        shutil.copy(OVMF_VARS, self.vars)
        self.proc = None
        self.sock = None
        self.buf = b""

    def start(self):
        if self.image:
            disk = ["-drive", f"if=none,id=esp,format=raw,file={self.image}"]
        else:
            disk = ["-drive", f"if=none,id=esp,format=raw,file=fat:rw:{self.esp}"]
        if self.esp_usb:
            disk += ["-device", f"usb-storage,drive=esp,bus={self.esp_usb},bootindex=0"]
        else:
            disk += ["-device", "ide-hd,drive=esp,bootindex=0"]
        # no text consoles (the default parallel port and monitor are vc ones): QEMU 8.2 aborts
        # on a device-targeted input-send-event when one exists
        args, self.kbds, self.pointers = bind_inputs(self.args)
        cmd = ["qemu-system-x86_64", "-display", "none", "-no-reboot", "-parallel", "none", "-monitor", "none", "-boot", "strict=on",
               "-drive", f"if=pflash,format=raw,readonly=on,file={OVMF_CODE}",
               "-drive", f"if=pflash,format=raw,file={self.vars}",
               "-serial", f"file:{self.serial}",
               "-qmp", f"unix:{self.qmp_path},server,nowait"] + args + disk
        if "-machine" not in self.args:
            cmd += ["-machine", "q35"]
        if "-m" not in self.args:
            cmd += ["-m", "1024"]
        if not any(a.startswith("-nic") or a == "-netdev" for a in self.args):
            cmd += ["-nic", "none"]
        self.cmdline = cmd
        self.proc = subprocess.Popen(cmd, stdout=open(os.path.join(self.work, "qemu.out"), "w"),
                                     stderr=subprocess.STDOUT)
        for _ in range(200):
            if os.path.exists(self.qmp_path):
                break
            time.sleep(0.05)
        self.sock = socket.socket(socket.AF_UNIX)
        for _ in range(100):
            try:
                self.sock.connect(self.qmp_path)
                break
            except OSError:
                time.sleep(0.1)
        self._recv()
        self.qmp("qmp_capabilities")

    def _recv(self):
        while b"\n" not in self.buf:
            d = self.sock.recv(65536)
            if not d:
                raise Fail("QMP closed (QEMU exited)")
            self.buf += d
        line, self.buf = self.buf.split(b"\n", 1)
        return json.loads(line)

    def qmp(self, cmd, **args):
        self.sock.sendall(json.dumps({"execute": cmd, "arguments": args}).encode() + b"\n")
        while True:
            r = self._recv()
            if "return" in r:
                return r["return"]
            if "error" in r:
                raise Fail(f"QMP {cmd}: {r['error']}")

    def text(self):
        try:
            with open(self.serial, "rb") as f:
                return ANSI.sub(b"", f.read()).replace(b"\r", b"").decode("latin-1")
        except FileNotFoundError:
            return ""

    def wait(self, pattern, timeout, start=0):
        rx = re.compile(pattern) if isinstance(pattern, str) else pattern
        t = time.time()
        while time.time() - t < timeout * SLOW:
            m = rx.search(self.text(), start)
            if m:
                return m
            if self.proc.poll() is not None:
                raise Fail(f"QEMU exited waiting for {rx.pattern!r}")
            time.sleep(0.25)
        raise Fail(f"timed out waiting for {rx.pattern!r}")

    def ev(self, events, device=None):
        a = {"events": events}
        if device in self.kbds:
            a["device"] = self.kbds[device]
        elif device in self.pointers:
            self.select_pointer(device)
        elif device:
            raise Fail(f"no input device {device}")
        self.qmp("input-send-event", **a)

    def hmp(self, line):
        return self.qmp("human-monitor-command", **{"command-line": line})

    def select_pointer(self, device):
        if getattr(self, "selected", None) == device:
            return
        # USB pointers' handlers in creation order (PS/2's left out)
        ids = sorted(int(m.group(1)) for m in re.finditer(r"Mouse #(\d+): (.*)", self.hmp("info mice"))
                     if "PS/2" not in m.group(2))
        check(len(ids) == len(self.pointers), f"info mice lists {len(ids)} USB pointers, wanted {self.pointers}")
        self.hmp(f"mouse_set {ids[self.pointers.index(device)]}")
        self.selected = device

    def add(self, driver, did, **props):
        """Hot-plug a device (an input device bound like bind_inputs does)."""
        if driver == "usb-kbd":
            used = set(self.kbds.values())
            props["display"] = next(d for d in [f"vga{i}" for i in range(8)] if d not in used)
            self.kbds[did] = props["display"]
        self.qmp("device_add", driver=driver, id=did, **props)
        if driver in POINTERS:
            self.pointers.append(did)

    def remove(self, did):
        self.qmp("device_del", id=did)
        self.kbds.pop(did, None)
        if did in self.pointers:
            self.pointers.remove(did)
        self.selected = None

    def key(self, q, device=None, hold=0.06):
        k = lambda down: {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": q}}}
        self.ev([k(True)], device)
        time.sleep(hold)
        self.ev([k(False)], device)
        time.sleep(hold)

    def keys(self, qs, device=None, hold=0.06):
        for q in qs:
            self.key(q, device, hold)

    def rel(self, dx, dy, device=None):
        self.ev([{"type": "rel", "data": {"axis": "x", "value": dx}},
                 {"type": "rel", "data": {"axis": "y", "value": dy}}], device)

    def abs(self, x, y, device=None):
        self.ev([{"type": "abs", "data": {"axis": "x", "value": x}},
                 {"type": "abs", "data": {"axis": "y", "value": y}}], device)

    def btn(self, b, down, device=None):
        self.ev([{"type": "btn", "data": {"down": down, "button": b}}], device)

    def type_text(self, s, device=None):
        names = {" ": "spc", "\n": "ret", ".": "dot", "-": "minus"}
        for ch in s:
            self.key(names.get(ch, ch), device, hold=0.08)

    def screendump(self):
        p = os.path.join(self.work, f"shot{time.time_ns()}.ppm")
        self.qmp("screendump", filename=p)
        for _ in range(50):
            if os.path.exists(p) and os.path.getsize(p) > 20:
                break
            time.sleep(0.05)
        time.sleep(0.1)
        return read_ppm(p)

    def stop(self):
        if self.proc and self.proc.poll() is None:
            try:
                self.qmp("quit")
            except Exception:
                pass
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()


POINTERS = ("usb-mouse", "usb-tablet", "usb-wacom-tablet")


def bind_inputs(args):
    """QMP aims key events at a display, not at a keyboard: give the display adapter the id
    vga0 (adding a VGA when the case names none), every further USB keyboard a secondary-vga
    of its own, and bind each keyboard to its display. Returns the arguments, the keyboards'
    displays, and the USB pointing devices in creation order (for mouse_set)."""
    out = list(args)
    if not any("id=vga0" in a for a in out):
        out = ["-vga", "none", "-device", "VGA,id=vga0"] + out
    kbds, pointers, extra = {}, [], []
    for i, a in enumerate(out):
        if not (i and out[i - 1] == "-device"):
            continue
        kind = a.split(",")[0]
        did = dict(kv.split("=", 1) for kv in a.split(",")[1:] if "=" in kv).get("id")
        if kind == "usb-kbd":
            disp = f"vga{len(kbds)}"
            if kbds:
                extra += ["-device", f"secondary-vga,id={disp}"]
            kbds[did] = disp
            out[i] = a + f",display={disp}"
        elif kind in POINTERS:
            pointers.append(did)
    return out + extra, kbds, pointers


def read_ppm(p):
    with open(p, "rb") as f:
        data = f.read()
    parts = data.split(maxsplit=4)
    check(parts[0] == b"P6", "screendump is not a PPM")
    w, h = int(parts[1]), int(parts[2])
    pix = parts[4][-w * h * 3:] if len(parts) == 5 else b""
    return w, h, pix


def pixel(img, x, y):
    w, _, pix = img
    i = (y * w + x) * 3
    return tuple(pix[i:i + 3])


# ------------------------------------------------------------------------------ event checks

def events(text, start=0):
    out = []
    for m in EVENT.finditer(text, start):
        kind, body = m.group(1), m.group(2)
        f = dict(kv.split(": ") for kv in body.split(", "))
        out.append((kind, f))
    return out


def key_events(evs):
    return [(int(f["scan"]), f["ext"] == "true", f["down"] == "true") for k, f in evs if k == "Key"]


def expect_keys(vm, qs, device=None, settle=3.0, hold=0.06):
    mark = len(vm.text())
    vm.keys(qs, device, hold)
    want = []
    for q in qs:
        s, e = SCANS[q]
        want += [(s, e, True), (s, e, False)]
    t = time.time()
    while time.time() - t < settle * SLOW + 2:
        got = key_events(events(vm.text(), mark))
        if len(got) >= len(want):
            break
        time.sleep(0.3)
    got = key_events(events(vm.text(), mark))
    check(got == want, f"keys via {device or 'default'}: wanted {fmt(want)}\n   got {fmt(got)}")


def fmt(k):
    return " ".join(f"{s:02x}{'e' if e else ''}{'v' if d else '^'}" for s, e, d in k)


def expect_mouse(vm, device=None, moves=((10, 5), (-3, 7), (20, -11)), settle=3.0, wheel=True):
    mark = len(vm.text())
    for dx, dy in moves:
        vm.rel(dx, dy, device)
        time.sleep(0.08)
    for b in ["left", "right", "middle"]:
        vm.btn(b, True, device)
        time.sleep(0.08)
        vm.btn(b, False, device)
        time.sleep(0.08)
    if wheel:
        vm.btn("wheel-up", True, device)
        vm.btn("wheel-up", False, device)
        time.sleep(0.08)
    wx = sum(m[0] for m in moves)
    wy = sum(m[1] for m in moves)
    t = time.time()
    while time.time() - t < settle * SLOW + 2:
        evs = events(vm.text(), mark)
        x = sum(int(f["dx"]) for k, f in evs if k == "Move")
        y = sum(int(f["dy"]) for k, f in evs if k == "Move")
        b = [(int(f["index"]), f["down"] == "true") for k, f in evs if k == "Button"]
        if (x, y) == (wx, wy) and len(b) >= 6:
            break
        time.sleep(0.3)
    check((x, y) == (wx, wy), f"mouse via {device or 'default'}: motion {(x, y)}, wanted {(wx, wy)}")
    check(b == [(0, True), (0, False), (1, True), (1, False), (2, True), (2, False)],
          f"mouse via {device or 'default'}: buttons {b}")
    if wheel:
        w = [int(f["notches"]) for k, f in evs if k == "Wheel"]
        check(sum(w) == 1, f"mouse via {device or 'default'}: wheel {w}")


def finish_input_test(vm, kbd=None):
    """Esc three times ends the test; then the firmware must have the keyboard back."""
    mark = len(vm.text())
    vm.keys(["esc", "esc", "esc"], kbd, hold=0.1)
    vm.wait(PROMPT, 60, mark)
    time.sleep(1)
    mark = len(vm.text())
    vm.type_text("echo back\n", kbd)
    vm.wait(r"\nback", 60, mark)


def screenshot_checks(vm):
    """The checkpoint display: digits drawn, the watchdog square blinking, no stall square."""
    shots = []
    for _ in range(8):
        shots.append(vm.screendump())
        time.sleep(0.3)
    greens = {pixel(s, 165, 6)[1] > 128 for s in shots}
    check(greens == {True, False}, f"watchdog square does not blink: {[pixel(s, 165, 6) for s in shots]}")
    reds = [pixel(s, 177, 6) for s in shots]
    check(all(r[0] < 128 for r in reds), f"stall square lit: {reds}")
    # the USB callback count at x=122 is redrawn by the watchdog on every tick
    white = sum(1 for x in range(122, 154) for y in range(2, 14) if pixel(shots[-1], x, y) == (255, 255, 255))
    check(white > 20, "no callback count drawn")


# -------------------------------------------------------------------------------- the cases

CASES = []


def case(name, **kw):
    def deco(f):
        CASES.append((name, f, kw))
        return f
    return deco


def run_input(vm, kbds, mice, tablets=(), screenshots=False, mark_logs=()):
    vm.start()
    vm.wait("Input test:", 300)
    for m in mark_logs:
        vm.wait(m, 30)
    time.sleep(1.5)
    for k in kbds:
        expect_keys(vm, KEYSET, k)
    for m in mice:
        expect_mouse(vm, m, wheel=True)
    for t in tablets:
        # not boot-protocol devices: read through the firmware's absolute pointer, when it
        # has a driver for them and there is no mouse
        if "input: firmware console pointer" not in vm.text():
            vm.log(f"{t}: no firmware pointer for the tablet (OVMF has no USB tablet driver); left alone")
            continue
        mark = len(vm.text())
        vm.abs(0x4000, 0x2000, t)
        time.sleep(1)
        vm.abs(0x7fff, 0x7fff, t)
        vm.wait(r"input: Abs", 20, mark)
    if screenshots:
        screenshot_checks(vm)
    finish_input_test(vm, kbds[0] if kbds else None)
    tail = vm.text()
    check("panicked" not in tail, "panic in the log")


USB_HC = {
    "qemu-xhci": ("qemu-xhci", "hc.0"),
    "nec-usb-xhci": ("nec-usb-xhci", "hc.0"),
    "usb-ehci": ("usb-ehci", "hc.0"),
    "ich9-ehci1": ("ich9-usb-ehci1", "hc.0"),
    "piix3-uhci": ("piix3-usb-uhci", "hc.0"),
    "piix4-uhci": ("piix4-usb-uhci", "hc.0"),
    "ich9-uhci1": ("ich9-usb-uhci1", "hc.0"),
    "ohci": ("pci-ohci", "hc.0"),
}

for hc, (dev, bus) in USB_HC.items():
    for machine in ["q35", "pc"]:
        @case(f"input/{hc}/{machine}")
        def _(vm_for, hc=hc, dev=dev, bus=bus, machine=machine):
            vm = vm_for(["-machine", machine, "-device", f"{dev},id=hc",
                         "-device", f"usb-kbd,id=k1,bus={bus}", "-device", f"usb-mouse,id=m1,bus={bus}"],
                        ["gvwin.efi --inputtest"])
            if hc == "ohci":
                # OVMF has no OHCI driver: no USB devices at all, PS/2 carries on
                vm.log("OVMF has no OHCI driver: the USB devices are not there, PS/2 is used")
                run_input(vm, [None], [None], mark_logs=[r"ps2: keyboard and mouse"])
                check("usb: keyboard" not in vm.text(), "a keyboard behind OHCI?")
                return
            run_input(vm, ["k1"], ["m1"], mark_logs=[r"usb: keyboard on endpoint", r"usb: mouse on endpoint"])


# polling (uefi.usb = "poll", what "auto" chooses on Insyde firmware) on each controller, with
# devices that repeat their reports at the idle rate asked of them (QEMU's do) and, as
# "poll-on-change", devices that report on change only, like those that refuse the idle rate:
# every read of an idle one then ends in a timeout
POLL = {"poll": ["set GVWIN_USB poll"], "poll-on-change": ["set GVWIN_USB poll-on-change"]}

for hc, (dev, bus) in USB_HC.items():
    if hc == "ohci":
        continue
    for mode, setup in POLL.items():
        if mode == "poll-on-change" and "xhci" not in hc:
            # A report that the device sends just as a read's wait ends is lost where the
            # firmware does not look again after giving up (only edk2's xHCI driver does).
            # QEMU's UHCI and EHCI make that moment long: they keep the cancelled transfer
            # alive for some frames and throw away what it still receives, so an event is
            # lost every few seconds here. On hardware the moment is a millisecond or less;
            # devices that repeat their reports (above) do not have it at all.
            continue
        @case(f"input/{mode}/{hc}")
        def _(vm_for, hc=hc, dev=dev, bus=bus, mode=mode, setup=setup):
            vm = vm_for(["-device", f"{dev},id=hc", "-device", f"usb-kbd,id=k1,bus={bus}",
                         "-device", f"usb-mouse,id=m1,bus={bus}"],
                        setup + ["gvwin.efi --inputtest"])
            vm.start()
            vm.wait("Input test:", 300)
            for m in [r"usb: reports polled", r"usb: keyboard on endpoint", r"usb: mouse on endpoint"]:
                vm.wait(m, 30)
            time.sleep(1)
            takes = len(re.findall(r"asked to repeat its reports, and takes that", vm.text()))
            check(takes == (2 if mode == "poll" else 0), f"{takes} devices repeat their reports")
            time.sleep(1.5)
            # several rounds: a report lost now and then would show
            for _ in range(3):
                expect_keys(vm, KEYSET, "k1")
                expect_mouse(vm, "m1")
                time.sleep(0.7)
            finish_input_test(vm, "k1")
            check("panicked" not in vm.text(), "panic in the log")
            poll_health(vm, 2)


@case("input/poll/hub-tree-and-hotplug")
def _(vm_for):
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-hub,id=h1,bus=hc.0,port=1",
                 "-device", "usb-kbd,id=k1,bus=hc.0,port=1.2", "-device", "usb-mouse,id=m1,bus=hc.0,port=1.3",
                 "-device", "usb-kbd,id=k2,bus=hc.0,port=2",
                 # a display for the keyboard plugged in later to send its keys through
                 "-device", "secondary-vga,id=vga2"],
                ["set GVWIN_USB poll", "gvwin.efi --inputtest"])
    vm.start()
    vm.wait("Input test:", 300)
    vm.wait(r"usb: reports polled", 30)
    time.sleep(1.5)
    expect_keys(vm, KEYSET, "k1")
    expect_keys(vm, KEYSET, "k2")
    expect_mouse(vm, "m1")
    # a mouse and a keyboard plugged in while it runs, then one pulled
    mark = len(vm.text())
    vm.add("usb-mouse", "m2", bus="hc.0", port="3")
    vm.add("usb-kbd", "k3", bus="hc.0", port="4")
    vm.wait(r"usb: device \d+: mouse", 60, mark)
    time.sleep(3)
    expect_mouse(vm, "m2")
    expect_keys(vm, ["a", "b"], "k3")
    mark = len(vm.text())
    vm.remove("k2")
    vm.wait(r"usb: device \d+ removed", 60, mark)
    expect_keys(vm, ["c"], "k1")
    finish_input_test(vm, "k1")


@case("input/poll/typing", setup=POLL["poll"])
@case("input/poll-on-change/typing", setup=POLL["poll-on-change"])
def _(vm_for, setup):
    # brisk typing (40 ms a key), and shortcuts with modifiers held, all through polling
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0", "-device", "usb-mouse,id=m1,bus=hc.0"],
                setup + ["gvwin.efi --inputtest"])
    vm.start()
    vm.wait("Input test:", 300)
    time.sleep(1.5)
    rng = random.Random(11)
    seq = [rng.choice(["a", "b", "c", "q", "z", "1", "0", "up", "kp_enter"]) for _ in range(120)]
    expect_keys(vm, seq, "k1", settle=10, hold=0.04)
    # Ctrl+Alt+C: each modifier pressed, the key, released in reverse
    mark = len(vm.text())
    k = lambda q, d: {"type": "key", "data": {"down": d, "key": {"type": "qcode", "data": q}}}
    for q in ["ctrl", "alt", "c"]:
        vm.ev([k(q, True)], "k1"); time.sleep(0.05)
    time.sleep(0.2)
    for q in ["c", "alt", "ctrl"]:
        vm.ev([k(q, False)], "k1"); time.sleep(0.05)
    time.sleep(2 * SLOW)
    got = key_events(events(vm.text(), mark))
    want = [(SCANS[q][0], SCANS[q][1], True) for q in ["ctrl", "alt", "c"]] + [(SCANS[q][0], SCANS[q][1], False) for q in ["c", "alt", "ctrl"]]
    check(got == want, f"Ctrl+Alt+C: got {fmt(got)}")
    finish_input_test(vm, "k1")


def poll_health(vm, devices):
    """What polling came to, from the statistics the program logs when it ends: every device
    read, none failing, the bus left alone for a good part of the time."""
    text = vm.text()
    check("poll failed" not in text, "a poll failed: " + " / ".join(re.findall(r"usb: device \d+: poll failed.*", text)[:3]))
    check("reports dropped" not in text, "reports dropped")
    last = {}
    for m in re.finditer(r"usb: device (\d+) \((\w+), .*?: (\d+) polls in \d+ s: (\d+) reports \(\d+ repeats\), (\d+) idle, (\d+) errors.*?; (\d+) reports and (\d+) errors so far", text):
        last[int(m.group(1))] = (m.group(2), int(m.group(7)), int(m.group(8)))
    check(len(last) >= devices, f"statistics of {len(last)} devices, wanted {devices}: {last}")
    check(all(e == 0 for _, _, e in last.values()), f"polling errors: {last}")
    shares = [int(x) for x in re.findall(r"usb: polling took (\d+)% of the time", text)]
    check(shares and max(shares) <= 75, f"polling took {shares}% of the time")
    vm.log(f"polling: {last}, {shares}% of the time")


@case("input/poll/idle-then-use")
def _(vm_for):
    # devices that have nothing to say for a while (every read of them ends in a timeout, which
    # must not count against them), then used, left alone and used again; the boot medium on
    # the same controller
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0", "-device", "usb-mouse,id=m1,bus=hc.0",
                 "-device", "usb-kbd,id=k2,bus=hc.0", "-device", "usb-mouse,id=m2,bus=hc.0"],
                ["set GVWIN_USB poll", "gvwin.efi --inputtest"], esp_usb="hc.0")
    vm.start()
    vm.wait("Input test:", 300)
    vm.wait(r"usb: reports polled", 30)
    time.sleep(8)
    expect_mouse(vm, "m1")
    expect_keys(vm, KEYSET, "k1")
    time.sleep(6)
    expect_keys(vm, KEYSET[:6], "k2")
    expect_mouse(vm, "m2")
    expect_mouse(vm, "m1")
    time.sleep(4)
    expect_keys(vm, ["a", "shift", "up"], "k1")
    finish_input_test(vm, "k1")
    poll_health(vm, 4)


@case("input/poll/motion-while-typing", setup=POLL["poll"])
@case("input/poll-on-change/motion-while-typing", setup=POLL["poll-on-change"])
def _(vm_for, setup):
    # the pointer must keep moving: a mouse moved without a pause for several seconds while
    # keys are typed and held on the keyboard, a button held through part of it (a drag).
    # Every count and every event arrives, and the mouse is read without long pauses (the
    # program's trace of its polls tells)
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0", "-device", "usb-mouse,id=m1,bus=hc.0"],
                setup + ["set GVWIN_USBTRACE 1", "gvwin.efi --inputtest"])
    vm.start()
    vm.wait("Input test:", 300)
    time.sleep(1.5)
    expect_keys(vm, ["a"], "k1")
    expect_mouse(vm, "m1", wheel=False)
    mouse = int(re.search(r"usb: device (\d+): mouse", vm.text()).group(1))
    mark = len(vm.text())
    k = lambda q, d: {"type": "key", "data": {"down": d, "key": {"type": "qcode", "data": q}}}
    typed = []
    n = 400
    for i in range(n):
        vm.rel(2, -1, "m1")
        if i == 50:
            vm.ev([k("shift", True)], "k1")
        if i == 100:
            vm.btn("left", True, "m1")
        if i == 250:
            vm.btn("left", False, "m1")
        if i == 300:
            vm.ev([k("shift", False)], "k1")
        if 60 <= i < 290 and i % 20 == 0:
            vm.ev([k("b", True)], "k1")
            typed.append("b")
        if 60 <= i < 290 and i % 20 == 6:
            vm.ev([k("b", False)], "k1")
        time.sleep(0.008)
    time.sleep(3 * SLOW)
    evs = events(vm.text(), mark)
    x = sum(int(f["dx"]) for kind, f in evs if kind == "Move")
    y = sum(int(f["dy"]) for kind, f in evs if kind == "Move")
    check((x, y) == (2 * n, -n), f"motion {(x, y)}, wanted {(2 * n, -n)}")
    b = [(int(f["index"]), f["down"] == "true") for kind, f in evs if kind == "Button"]
    check(b == [(0, True), (0, False)], f"buttons {b}")
    keys = key_events(evs)
    want = [(0x2A, False, True)] + [(0x30, False, d) for _ in typed for d in (True, False)] + [(0x2A, False, False)]
    check(keys == want, f"keys while moving: {fmt(keys)}")
    # the drag: motion between the button's press and its release
    kinds = [kind for kind, _ in evs]
    down, up = kinds.index("Button"), len(kinds) - 1 - kinds[::-1].index("Button")
    check(kinds[down:up].count("Move") > 20, "no motion while the button was held")
    # the mouse's polls while it moved (from its first to its last report with news in it;
    # reports that only repeat are all zero): no long pauses
    trace = re.findall(r"usb: trace: device (\d+) at (\d+) us: (\w+) in \d+ us \(.*?\) \[([^\]]*)\]", vm.text()[mark:])
    polls = [int(t) / 1000 for d, t, o, r in trace if int(d) == mouse]
    reports = [int(t) / 1000 for d, t, o, r in trace if int(d) == mouse and o == "Report" and r.replace("00", "").strip(", ")]
    check(len(reports) > 100, f"{len(reports)} mouse reports")
    moving = [t for t in polls if reports[0] <= t <= reports[-1]]
    gaps = sorted(b - a for a, b in zip(moving, moving[1:]))
    vm.log(f"mouse polled {len(moving)} times in {reports[-1] - reports[0]:.0f} ms of motion; longest pause {gaps[-1]:.1f} ms, median {gaps[len(gaps) // 2]:.1f} ms")
    check(gaps[-1] <= 120 * SLOW, f"the mouse was not read for {gaps[-1]:.0f} ms while it moved")
    check(gaps[len(gaps) // 2] <= 40 * SLOW, f"the mouse was read every {gaps[len(gaps) // 2]:.0f} ms (median) while it moved")
    finish_input_test(vm, "k1")
    poll_health(vm, 2)


for mode, setup in [("async", ["set GVWIN_USB async"])] + list(POLL.items()):
    @case(f"input/hold-and-rollover/{mode}")
    def _(vm_for, mode=mode, setup=setup):
        # a key held for two seconds is one press and one release; shortcuts with three
        # modifiers; more keys down than a boot-protocol report holds (the keyboard then
        # reports ErrorRollOver): the six it could report are pressed, nothing sticks, and
        # the keyboard goes on working
        vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0", "-device", "usb-mouse,id=m1,bus=hc.0"],
                    setup + ["gvwin.efi --inputtest"])
        vm.start()
        vm.wait("Input test:", 300)
        time.sleep(1.5)
        k = lambda q, d: {"type": "key", "data": {"down": d, "key": {"type": "qcode", "data": q}}}
        sc = lambda q, d: (SCANS[q][0], SCANS[q][1], d)

        def play(steps, what, want, pause=0.06):
            mark = len(vm.text())
            for q, d in steps:
                if q is None:
                    time.sleep(d)
                else:
                    vm.ev([k(q, d)], "k1")
                    time.sleep(pause)
            time.sleep(2 * SLOW)
            got = key_events(events(vm.text(), mark))
            check(got == want, f"{what}: got {fmt(got)}\n   wanted {fmt(want)}")

        play([("a", True), (None, 2.0), ("a", False)], "a key held", [sc("a", True), sc("a", False)])
        chord = ["ctrl", "shift", "alt", "delete"]
        play([(q, True) for q in chord] + [(None, 0.5)] + [(q, False) for q in reversed(chord)], "Ctrl+Shift+Alt+Delete",
             [sc(q, True) for q in chord] + [sc(q, False) for q in reversed(chord)])
        # a modifier held over several keys, released after them
        play([("shift_r", True), ("a", True), ("a", False), ("b", True), ("b", False), (None, 0.3), ("shift_r", False)], "Shift held over two keys",
             [sc("shift_r", True), sc("a", True), sc("a", False), sc("b", True), sc("b", False), sc("shift_r", False)])
        # two keys overlapping, as in fast typing: a down, b down, a up, b up
        play([("a", True), ("b", True), ("a", False), ("b", False)], "overlapping keys",
             [sc("a", True), sc("b", True), sc("a", False), sc("b", False)], pause=0.04)
        many = ["a", "b", "c", "q", "z", "1", "0"]
        play([(q, True) for q in many] + [(None, 0.5)] + [(q, False) for q in reversed(many)], "seven keys down",
             [sc(q, True) for q in many[:6]] + [sc(q, False) for q in reversed(many[:6])])
        expect_keys(vm, KEYSET, "k1")
        expect_mouse(vm, "m1")
        finish_input_test(vm, "k1")
        if mode != "async":
            poll_health(vm, 2)


@case("input/poll/flood", setup=POLL["poll"])
@case("input/poll-on-change/flood", setup=POLL["poll-on-change"])
def _(vm_for, setup):
    # keys faster than anyone types (25 ms a key) and 600 motion events without a pause,
    # through polling: every one, in order
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0", "-device", "usb-mouse,id=m1,bus=hc.0"],
                setup + ["gvwin.efi --inputtest"])
    vm.start()
    vm.wait("Input test:", 300)
    time.sleep(1.5)
    rng = random.Random(5)
    seq = [rng.choice(["a", "b", "c", "q", "z", "1", "0", "shift"]) for _ in range(200)]
    expect_keys(vm, seq, "k1", settle=15, hold=0.0125)
    mark = len(vm.text())
    for _ in range(600):
        vm.rel(1, -1, "m1")
    time.sleep(5 * SLOW)
    evs = events(vm.text(), mark)
    x = sum(int(f["dx"]) for kind, f in evs if kind == "Move")
    y = sum(int(f["dy"]) for kind, f in evs if kind == "Move")
    check((x, y) == (600, -600), f"flood: motion {(x, y)}")
    finish_input_test(vm, "k1")
    poll_health(vm, 2)


@case("input/xhci-hub-tree")
def _(vm_for):
    # keyboards and mice behind two levels of hubs, plus one on the root
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-hub,id=h1,bus=hc.0,port=1",
                 "-device", "usb-hub,id=h2,bus=hc.0,port=1.1",
                 "-device", "usb-kbd,id=k1,bus=hc.0,port=1.2", "-device", "usb-kbd,id=k2,bus=hc.0,port=1.1.3",
                 "-device", "usb-mouse,id=m1,bus=hc.0,port=1.1.4", "-device", "usb-kbd,id=k3,bus=hc.0,port=2",
                 "-device", "usb-mouse,id=m2,bus=hc.0,port=3"],
                ["gvwin.efi --inputtest"])
    run_input(vm, ["k1", "k2", "k3"], ["m1", "m2"])


@case("input/mixed-controllers")
def _(vm_for):
    # a keyboard on each of xHCI, EHCI and UHCI at once, mice spread over them
    vm = vm_for(["-device", "qemu-xhci,id=x", "-device", "usb-ehci,id=e", "-device", "piix3-usb-uhci,id=u",
                 "-device", "usb-kbd,id=k1,bus=x.0", "-device", "usb-kbd,id=k2,bus=e.0",
                 "-device", "usb-kbd,id=k3,bus=u.0", "-device", "usb-mouse,id=m1,bus=u.0",
                 "-device", "usb-mouse,id=m2,bus=x.0"],
                ["gvwin.efi --inputtest"])
    run_input(vm, ["k1", "k2", "k3"], ["m1", "m2"])


@case("input/ps2-only")
def _(vm_for):
    vm = vm_for([], ["gvwin.efi --inputtest"])
    run_input(vm, [None], [None], mark_logs=[r"ps2: keyboard and mouse"])


@case("input/ps2-only/pc")
def _(vm_for):
    vm = vm_for(["-machine", "pc"], ["gvwin.efi --inputtest"])
    run_input(vm, [None], [None], mark_logs=[r"ps2: keyboard and mouse"])


@case("input/tablet-only")
def _(vm_for):
    # an absolute pointer (not a boot mouse): left to the firmware's pointer protocol
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0",
                 "-device", "usb-tablet,id=t1,bus=hc.0"],
                ["gvwin.efi --inputtest"])
    run_input(vm, ["k1"], [], tablets=["t1"])


@case("input/kbd-mouse-tablet-storage-wacom")
def _(vm_for):
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0",
                 "-device", "usb-mouse,id=m1,bus=hc.0", "-device", "usb-tablet,id=t1,bus=hc.0",
                 "-device", "usb-wacom-tablet,id=w1,bus=hc.0",
                 "-drive", f"if=none,id=stick,format=raw,file=fat:rw:{tempfile.mkdtemp()}",
                 "-device", "usb-storage,drive=stick,bus=hc.0",
                 "-device", "usb-serial,bus=hc.0,chardev=nul", "-chardev", "null,id=nul"],
                ["gvwin.efi --inputtest"])
    run_input(vm, ["k1"], ["m1"])


@case("input/boot-from-usb-stick-xhci")
def _(vm_for):
    # the boot medium on the same xHCI as the keyboard and mouse (a USB stick)
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0",
                 "-device", "usb-mouse,id=m1,bus=hc.0"],
                ["gvwin.efi --inputtest"], esp_usb="hc.0")
    run_input(vm, ["k1"], ["m1"])


@case("input/boot-from-usb-stick-ehci")
def _(vm_for):
    vm = vm_for(["-device", "usb-ehci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0",
                 "-device", "usb-mouse,id=m1,bus=hc.0"],
                ["gvwin.efi --inputtest"], esp_usb="hc.0")
    run_input(vm, ["k1"], ["m1"])


for cpu, smp, mem in [("qemu64", 1, "512"), ("qemu64", 4, "4096"), ("Skylake-Client-v1", 2, "2048"),
                      ("EPYC-v1", 2, "1024"), ("Nehalem", 1, "768"), ("Icelake-Server-v1", 4, "1024"),
                      ("max", 2, "3072"), ("Opteron_G3", 1, "1024")]:
    @case(f"input/cpu-{cpu}-smp{smp}-{mem}M")
    def _(vm_for, cpu=cpu, smp=smp, mem=mem):
        vm = vm_for(["-cpu", cpu, "-smp", str(smp), "-m", mem, "-device", "qemu-xhci,id=hc",
                     "-device", "usb-kbd,id=k1,bus=hc.0", "-device", "usb-mouse,id=m1,bus=hc.0"],
                    ["gvwin.efi --inputtest"])
        run_input(vm, ["k1"], ["m1"])


for vga in ["VGA", "virtio-vga", "cirrus-vga", "qxl-vga", "bochs-display", "ramfb", "virtio-gpu-pci"]:
    @case(f"input/display-{vga}")
    def _(vm_for, vga=vga):
        disp = ["-vga", "none", "-device", f"{vga},id=vga0"]
        vm = vm_for(disp + ["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0",
                            "-device", "usb-mouse,id=m1,bus=hc.0"],
                    ["gvwin.efi --inputtest"])
        run_input(vm, ["k1"], ["m1"], screenshots=vga in ("VGA", "virtio-vga", "bochs-display"))


@case("input/display-two-adapters")
def _(vm_for):
    # two graphics outputs (a laptop's panel and HDMI port, two GPUs): the firmware's console
    # splitter then has no frame buffer, and the diagnostics must still be drawn
    disp = ["-vga", "none", "-device", "VGA,id=vga0", "-device", "secondary-vga,id=vga1"]
    vm = vm_for(disp + ["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0",
                        "-device", "usb-mouse,id=m1,bus=hc.0"],
                ["gvwin.efi --inputtest"])
    run_input(vm, ["k1"], ["m1"], screenshots=True)
    gops = re.findall(r"gop \d+.*", vm.text())
    vm.log(" / ".join(gops))


@case("input/display-console-splitter")
def _(vm_for):
    # the program given the console splitter (no frame buffer), as some firmwares do
    disp = ["-vga", "none", "-device", "VGA,id=vga0", "-device", "secondary-vga,id=vga1"]
    vm = vm_for(disp + ["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0",
                        "-device", "usb-mouse,id=m1,bus=hc.0"],
                ["set GVWIN_GOP bltonly", "gvwin.efi --inputtest"])
    run_input(vm, ["k1"], ["m1"], screenshots=True)
    check("GVWIN_GOP=bltonly" in vm.text(), "the splitter was not used")


@case("input/hotplug-cycles")
def _(vm_for):
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k0,bus=hc.0",
                 "-device", "usb-mouse,id=m0,bus=hc.0"], ["gvwin.efi --inputtest"])
    vm.start()
    vm.wait("Input test:", 300)
    time.sleep(1.5)
    expect_keys(vm, ["a", "b"], "k0")
    for i in range(1, 9):
        # a key held while its keyboard is pulled is released
        mark = len(vm.text())
        k = {"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": "shift"}}}
        vm.ev([k], f"k{i - 1}")
        time.sleep(0.3)
        vm.remove(f"k{i - 1}")
        vm.wait(r"usb: device \d+ removed", 60, mark)
        evs = key_events(events(vm.text(), mark))
        check(evs[-1] == (0x2A, False, False), f"cycle {i}: shift not released on unplug: {fmt(evs)}")
        vm.add("usb-kbd", f"k{i}", bus="hc.0")
        vm.wait(r"usb: device \d+: first report|", 1, mark)
        time.sleep(4)
        expect_keys(vm, ["c", "z", "kp_enter"], f"k{i}")
        if i % 3 == 0:
            vm.remove(f"m{i // 3 - 1}")
            time.sleep(3)
            vm.add("usb-mouse", f"m{i // 3}", bus="hc.0")
            time.sleep(4)
            expect_mouse(vm, f"m{i // 3}")
    finish_input_test(vm, "k8")


@case("input/hotplug-onto-hub")
def _(vm_for):
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-hub,id=h,bus=hc.0,port=1",
                 "-device", "usb-kbd,id=k0,bus=hc.0,port=2", "-device", "secondary-vga,id=vga1"],
                ["gvwin.efi --inputtest"])
    vm.start()
    vm.wait("Input test:", 300)
    time.sleep(1.5)
    vm.add("usb-kbd", "k1", bus="hc.0", port="1.3")
    vm.add("usb-mouse", "m1", bus="hc.0", port="1.4")
    time.sleep(6)
    expect_keys(vm, KEYSET[:8], "k1")
    expect_mouse(vm, "m1")
    vm.remove("k1")
    time.sleep(3)
    expect_keys(vm, ["a"], "k0")
    finish_input_test(vm, "k0")


@case("input/flood")
def _(vm_for):
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0",
                 "-device", "usb-mouse,id=m1,bus=hc.0", "-device", "usb-kbd,id=k2,bus=hc.0"],
                ["gvwin.efi --inputtest"])
    vm.start()
    vm.wait("Input test:", 300)
    time.sleep(1.5)
    # 300 keys as fast as QMP takes them on one keyboard: every one, in order
    rng = random.Random(7)
    mark = len(vm.text())
    seq = [rng.choice(["a", "b", "c", "q", "z", "1", "0", "shift", "up", "kp_enter"]) for _ in range(300)]
    for q in seq:
        vm.key(q, "k1", hold=0.012)
    want = []
    for q in seq:
        s, e = SCANS[q]
        want += [(s, e, True), (s, e, False)]
    t = time.time()
    while time.time() - t < 30 * SLOW:
        got = key_events(events(vm.text(), mark))
        if len(got) >= len(want):
            break
        time.sleep(0.5)
    check(got == want, f"flood: {len(got)} key events of {len(want)}; first difference at "
                       f"{next((i for i, (a, b) in enumerate(zip(got, want)) if a != b), min(len(got), len(want)))}")
    # two keyboards at once, letters on one and digits on the other: each keyboard's keys in
    # order (between the two, reports of the same frame come in either order)
    mark = len(vm.text())
    letters = [rng.choice(["a", "b", "c", "q", "z"]) for _ in range(100)]
    digits = [rng.choice(["1", "0"]) for _ in range(100)]
    for a, d in zip(letters, digits):
        vm.key(a, "k1", hold=0.01)
        vm.key(d, "k2", hold=0.01)
    time.sleep(5)
    got = key_events(events(vm.text(), mark))
    for name, keys in (("letters", letters), ("digits", digits)):
        scans = {SCANS[q][0] for q in keys}
        mine = [k for k in got if k[0] in scans]
        want = [x for q in keys for x in ((SCANS[q][0], False, True), (SCANS[q][0], False, False))]
        check(mine == want, f"flood, two keyboards: {name} {len(mine)} events of {len(want)}")
    # 600 motion events with no pause
    mark = len(vm.text())
    for _ in range(600):
        vm.rel(1, -1, "m1")
    time.sleep(5)
    evs = events(vm.text(), mark)
    x = sum(int(f["dx"]) for k, f in evs if k == "Move")
    y = sum(int(f["dy"]) for k, f in evs if k == "Move")
    check((x, y) == (600, -600), f"flood: motion {(x, y)}")
    check("reports dropped" not in vm.text(), "reports dropped")
    finish_input_test(vm, "k1")


@case("input/usb-off-falls-back")
def _(vm_for):
    # no PS/2 controller described... the q35 one is; take USB out: the PS/2 path still works and
    # USB devices stay with the firmware
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0"],
                ["gvwin.efi --inputtest"])
    run_input(vm, ["k1"], [None])


# ---------------------------------------------------------------------------------- network

class Hub:
    """A NetHub stand-in: echoes every frame back, each connection on a thread of its own (a
    client that lost its link reconnects while its old connection is still open here); can
    drop the newest connection on demand."""

    def __init__(self):
        self.srv = socket.socket()
        self.srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.srv.bind(("127.0.0.1", 0))
        self.srv.listen(8)
        self.port = self.srv.getsockname()[1]
        self.connections = 0
        self.frames = 0
        self.conns = []
        self.alive = True
        self.lock = threading.Lock()
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while self.alive:
            try:
                c, _ = self.srv.accept()
            except OSError:
                return
            with self.lock:
                self.connections += 1
                self.conns.append(c)
            threading.Thread(target=self.serve, args=(c,), daemon=True).start()

    def serve(self, c):
        buf = b""
        try:
            while True:
                d = c.recv(65536)
                if not d:
                    break
                buf += d
                while len(buf) >= 2 and len(buf) >= 2 + int.from_bytes(buf[:2], "big"):
                    n = int.from_bytes(buf[:2], "big")
                    f, buf = buf[2:2 + n], buf[2 + n:]
                    with self.lock:
                        self.frames += 1
                    c.sendall(n.to_bytes(2, "big") + f)
        except OSError:
            pass
        c.close()

    def drop(self):
        with self.lock:
            c = self.conns[-1] if self.conns else None
        if c:
            try:
                c.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def close(self):
        self.alive = False
        self.srv.close()
        for c in self.conns:
            try:
                c.close()
            except OSError:
                pass


def net_ok(vm, secs):
    m = vm.wait(r"connected to NetHub; (\d+) frame\(s\) sent, (\d+) received", 120 + secs)
    sent, got = int(m.group(1)), int(m.group(2))
    check(sent >= secs - 1 and got >= sent - 1, f"frames: {sent} sent, {got} received")
    vm.wait("interface given back to the firmware", 30)
    return sent, got


NICS = ["virtio-net-pci", "e1000", "e1000-82544gc", "e1000-82545em", "e1000e", "rtl8139", "pcnet",
        "ne2k_pci", "vmxnet3"]
# cards QEMU's iPXE ROM has no driver for (another PCI ID): the program must say so and end
for nic in ["i82557b", "i82559er", "i82801", "i82550"]:
    @case(f"net/no-firmware-driver-{nic}", hub=True)
    def _(vm_for, hub, nic=nic):
        vm = vm_for(["-nic", f"user,model={nic}"], [f"gvwin.efi --nettest 10.0.2.2:{hub.port} 3", "echo after"])
        vm.start()
        m = vm.wait(r"connected to NetHub;|no Ethernet interface", 200)
        if "no Ethernet" in m.group(0):
            vm.log("no firmware driver for this card")
            vm.wait(r"Press a key", 30)
            vm.key("ret")
        vm.wait(r"\nafter", 90)

for nic in NICS:
    for machine in (["q35", "pc"] if nic in ("virtio-net-pci", "e1000", "rtl8139") else ["q35"]):
        @case(f"net/{nic}/{machine}", hub=True)
        def _(vm_for, hub, nic=nic, machine=machine):
            vm = vm_for(["-machine", machine, "-nic", f"user,model={nic}"],
                        [f"gvwin.efi --nettest 10.0.2.2:{hub.port} 8",
                         "ifconfig -s eth0 dhcp", "stall 5000000", "ifconfig -l eth0"])
            vm.start()
            net_ok(vm, 8)
            # the firmware's network stack works again afterwards
            vm.wait(r"ipv4 address : 10\.0\.2\.15", 120)


@case("net/two-cards-first-without-link", hub=True)
def _(vm_for, hub):
    vm = vm_for(["-netdev", "socket,id=dead,listen=127.0.0.1:0".replace(":0", f":{free_port()}"),
                 "-device", "e1000,netdev=dead,id=n0,mac=52:54:00:00:00:01",
                 "-netdev", "user,id=up", "-device", "virtio-net-pci,netdev=up,mac=52:54:00:00:00:02"],
                [f"gvwin.efi --nettest 10.0.2.2:{hub.port} 6"])
    vm.start()
    # the first card has no link (nothing on its socket): link-state ordering picks the second,
    # or, where the driver cannot tell, DHCP fails on the first and says so
    vm.wait(r"connected to NetHub|NetHub: |no answer from a DHCP server", 200)
    t = vm.text()
    if "connected to NetHub" not in t:
        check("no answer from a DHCP server" in t, "neither connected nor a DHCP failure reported")
        vm.log("note: the dead card was chosen (its driver reports no link state)")


@case("net/link-down-then-up-reconnects", hub=True)
def _(vm_for, hub):
    vm = vm_for(["-nic", "user,model=virtio-net-pci,id=n0"],
                [f"gvwin.efi --nettest 10.0.2.2:{hub.port} 200"])
    vm.start()
    vm.wait(r"connected to NetHub 10\.0\.2\.2", 200)
    time.sleep(8)
    f0 = hub.frames
    check(f0 > 2, "no frames before the link went down")
    vm.qmp("set_link", name="n0", up=False)
    # about a minute of unanswered retransmissions, then the connection is given up
    vm.wait(r"NetHub connection lost \(the peer stopped answering\); reconnecting", 150)
    vm.qmp("set_link", name="n0", up=True)
    vm.wait(r"reconnected to NetHub", 120)
    time.sleep(6)
    check(hub.frames > f0 + 3, "no frames after reconnecting")
    check(hub.connections >= 2, f"hub saw {hub.connections} connection(s)")
    vm.wait("interface given back to the firmware", 200)


@case("net/hub-closes-reconnects", hub=True)
def _(vm_for, hub):
    vm = vm_for(["-nic", "user,model=e1000e"], [f"gvwin.efi --nettest 10.0.2.2:{hub.port} 45"])
    vm.start()
    vm.wait(r"connected to NetHub 10\.0\.2\.2", 200)
    for i in range(3):
        time.sleep(4)
        mark = len(vm.text())
        f0 = hub.frames
        hub.drop()
        vm.wait(r"NetHub connection closed by the peer; reconnecting", 60, mark)
        vm.wait(r"reconnected to NetHub", 60, mark)
        time.sleep(4)
        check(hub.frames > f0 + 1, f"round {i}: no frames after reconnecting")
    check(hub.connections >= 4, f"hub saw {hub.connections} connections")
    vm.wait("interface given back to the firmware", 120)


@case("net/refused")
def _(vm_for):
    vm = vm_for(["-nic", "user,model=virtio-net-pci"],
                [f"gvwin.efi --nettest 10.0.2.2:{free_port()} 3", "ifconfig -s eth0 dhcp",
                 "stall 5000000", "ifconfig -l eth0"])
    vm.start()
    vm.wait(r"NetHub: NetHub 10\.0\.2\.2:\d+: refused or reset by the peer", 200)
    vm.wait(r"ipv4 address : 10\.0\.2\.15", 120)


@case("net/no-dhcp")
def _(vm_for):
    p = free_port()
    vm = vm_for(["-netdev", f"socket,id=n,listen=127.0.0.1:{p}", "-device", "e1000,netdev=n"],
                ["gvwin.efi --nettest 10.0.2.2:3333 3", "echo after"])
    vm.start()
    vm.wait(r"no answer from a DHCP server", 200)
    vm.wait(r"\nafter", 60)


@case("net/unreachable-host", hub=True)
def _(vm_for, hub):
    # an address on the local network nobody has: ARP goes unanswered
    vm = vm_for(["-nic", "user,model=rtl8139"], [f"gvwin.efi --nettest 10.0.2.77:{hub.port} 3", "echo after"])
    vm.start()
    vm.wait(r"NetHub: NetHub 10\.0\.2\.77:\d+: (10\.0\.2\.77 does not answer ARP|no answer)", 200)
    vm.wait(r"\nafter", 60)


@case("net/interface-only")
def _(vm_for):
    vm = vm_for(["-nic", "user,model=pcnet"], ["gvwin.efi --nettest", "ifconfig -s eth0 dhcp",
                                               "stall 5000000", "ifconfig -l eth0"])
    vm.start()
    vm.wait("interface given back to the firmware", 200)
    vm.wait(r"ipv4 address : 10\.0\.2\.15", 120)


@case("net/no-card")
def _(vm_for):
    vm = vm_for([], ["gvwin.efi --nettest 10.0.2.2:1 3", "echo after"])
    vm.start()
    vm.wait(r"no Ethernet interface", 200)
    vm.wait(r"Press a key", 30)
    vm.key("ret")
    vm.wait(r"\nafter", 60)


@case("net/usb-net", hub=True)
def _(vm_for, hub):
    # a USB network adapter (CDC Ethernet): only if the firmware has a driver for it
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-netdev", "user,id=n", "-device", "usb-net,netdev=n,bus=hc.0"],
                [f"gvwin.efi --nettest 10.0.2.2:{hub.port} 4", "echo after"])
    vm.start()
    vm.wait(r"connected to NetHub;|no Ethernet interface|NetHub: ", 240)
    vm.wait(r"\nafter", 120)


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


# ---------------------------------------------------------------------------------- printing

CAPTURE = """#!/bin/sh
# a CUPS backend for the tests: each job's data as <dir>/<queue>-<job>.out
if [ $# -eq 0 ]; then echo 'direct capture "Unknown" "Capture"'; exit 0; fi
out="${DEVICE_URI#capture:}/${PRINTER}-$1.out"
if [ -n "$6" ]; then cat "$6" > "$out.tmp"; else cat > "$out.tmp"; fi
chmod 666 "$out.tmp"; mv "$out.tmp" "$out"
"""


class Cups:
    """A private CUPS server on 127.0.0.1 (the guest's 10.0.2.2) with two queues writing to a
    directory: "raw" (the document as it came) and "filtered" (Generic PostScript: CUPS
    converts). Under /var/tmp: its backends run as lp, which cannot enter private dirs."""

    def __init__(self):
        self.port = free_port()
        # on this machine's own LAN address, as a print server would be: a connection slirp
        # makes to 127.0.0.1 counts as local, and CUPS then refuses the Host: the guest sends
        self.addr = (subprocess.run(["hostname", "-I"], capture_output=True, text=True).stdout.split() or ["127.0.0.1"])[0]
        self.dir = tempfile.mkdtemp(prefix="gvwin-cups-", dir="/var/tmp")
        os.chmod(self.dir, 0o755)
        d = self.dir
        for sub in ["spool", "cache", "log", "state", "ppd"]:
            os.makedirs(os.path.join(d, sub))
        self.out = os.path.join(d, "out")
        os.makedirs(self.out)
        os.chmod(self.out, 0o777)
        # the system's filters and backends, and the capture backend
        sb = os.path.join(d, "serverbin")
        os.makedirs(os.path.join(sb, "backend"))
        for e in os.listdir("/usr/lib/cups"):
            if e != "backend":
                os.symlink(os.path.join("/usr/lib/cups", e), os.path.join(sb, e))
        for e in os.listdir("/usr/lib/cups/backend"):
            os.symlink(os.path.join("/usr/lib/cups/backend", e), os.path.join(sb, "backend", e))
        cap = os.path.join(sb, "backend", "capture")
        with open(cap, "w") as f:
            f.write(CAPTURE)
        os.chmod(cap, 0o755)
        with open(os.path.join(d, "cupsd.conf"), "w") as f:
            f.write(f"Listen {self.addr}:{self.port}\nLogLevel info\nDefaultAuthType None\nWebInterface No\n"
                    "<Location />\n  Order allow,deny\n  Allow all\n</Location>\n"
                    "<Policy default>\n  <Limit All>\n    Order allow,deny\n    Allow all\n  </Limit>\n</Policy>\n")
        with open(os.path.join(d, "cups-files.conf"), "w") as f:
            f.write(f"ServerRoot {d}\nRequestRoot {d}/spool\nCacheDir {d}/cache\nStateDir {d}/state\n"
                    f"AccessLog {d}/log/access_log\nErrorLog {d}/log/error_log\nPageLog {d}/log/page_log\n"
                    f"DataDir /usr/share/cups\nServerBin {sb}\n")
        self.proc = subprocess.Popen(["cupsd", "-f", "-c", f"{d}/cupsd.conf", "-s", f"{d}/cups-files.conf"])
        h = f"{self.addr}:{self.port}"
        for _ in range(50):
            if subprocess.run(["lpstat", "-h", h, "-r"], capture_output=True, text=True).stdout.startswith("scheduler is running"):
                break
            time.sleep(0.2)
        subprocess.run(["lpadmin", "-h", h, "-p", "raw", "-E", "-v", f"capture:{self.out}"], check=True, capture_output=True)
        subprocess.run(["lpadmin", "-h", h, "-p", "filtered", "-E", "-v", f"capture:{self.out}", "-m", "drv:///sample.drv/generic.ppd"],
                       check=True, capture_output=True)

    def jobs(self, queue, wait=60):
        t = time.time()
        while time.time() - t < wait:
            found = sorted(f for f in os.listdir(self.out) if f.startswith(queue + "-") and f.endswith(".out"))
            if found:
                with open(os.path.join(self.out, found[-1]), "rb") as f:
                    return f.read()
            time.sleep(0.5)
        raise Fail(f"no job reached the CUPS queue {queue}")

    def close(self):
        self.proc.terminate()
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        shutil.rmtree(self.dir, ignore_errors=True)


class JetDirect:
    """A raw printer port: keeps what each connection sent (optionally reading slowly, or
    closing early)."""

    def __init__(self, slow=0.0, close_after=None):
        self.srv = socket.socket()
        self.srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.srv.bind(("127.0.0.1", 0))
        self.srv.listen(4)
        self.port = self.srv.getsockname()[1]
        self.jobs = []
        self.slow, self.close_after = slow, close_after
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            try:
                c, _ = self.srv.accept()
            except OSError:
                return
            if self.slow:
                c.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
            data = b""
            while True:
                d = c.recv(4096 if self.slow else 65536)
                if not d:
                    break
                data += d
                if self.slow:
                    time.sleep(self.slow)
                if self.close_after and len(data) >= self.close_after:
                    break
            c.close()
            self.jobs.append(data)

    def close(self):
        self.srv.close()


def pcl_job(size, seed):
    """A LaserJet job of about `size` bytes: text lines, and raster graphics to make it big."""
    r = random.Random(seed)
    v = bytearray(b"\x1bE\x1b&l0O")
    v += b"GVWin matrix print test %d\r\n" % seed
    v += b"\x1b*t300R\x1b*r0A"
    while len(v) < size:
        row = bytes(r.randrange(256) for _ in range(300))
        v += b"\x1b*b%dW" % len(row) + row
    v += b"\x1b*rB\x0c\x1bE"
    return bytes(v)


UEL = b"\x1b%-12345X"


def print_case(vm_for, uri, startup_extra=(), files=None, nic="virtio-net-pci"):
    vm = vm_for(["-nic", f"user,model={nic}"],
                [f"gvwin.efi --printtest {uri} " + " ".join(startup_extra), "echo after"], files=files)
    vm.start()
    m = vm.wait(r"printtest: (printed \(.*\)|not printed: .*)", 400)
    vm.wait(r"\nafter", 60)
    return vm, m.group(1)


@case("print/ipp-cups-raw-queue-pdf", cups=True)
def _(vm_for, cups):
    job = pcl_job(30_000, 1)
    vm, r = print_case(vm_for, f"ipp://{cups.addr}:{cups.port}/printers/raw", ["\\\\job.pcl"], {"job.pcl": job})
    check(r.startswith("printed (job "), r)
    pdf = cups.jobs("raw")
    check(pdf.startswith(b"%PDF") and b"%%EOF" in pdf[-64:], f"the queue got {pdf[:20]!r}... ({len(pdf)} bytes)")


@case("print/ipp-cups-filtered-queue", cups=True)
def _(vm_for, cups):
    vm, r = print_case(vm_for, f"ipp://{cups.addr}:{cups.port}/printers/filtered")
    check(r.startswith("printed (job "), r)
    ps = cups.jobs("filtered", wait=120)
    check(ps.startswith(b"%!PS"), f"CUPS did not convert the PDF to PostScript: {ps[:20]!r}")


@case("print/ipp-cups-pcl-big", cups=True)
def _(vm_for, cups):
    # 2 MB of PCL as it is (format=pcl) to the raw queue: every byte, in order
    job = pcl_job(2_000_000, 2)
    vm, r = print_case(vm_for, f"ipp://{cups.addr}:{cups.port}/printers/raw?format=pcl", ["\\\\job.pcl"], {"job.pcl": job}, nic="e1000")
    check(r.startswith("printed (job "), r)
    got = cups.jobs("raw")
    check(got == job, f"the queue got {len(got)} bytes of {len(job)}, {'equal' if got == job else 'different'}")


@case("print/ipp-cups-no-such-queue", cups=True)
def _(vm_for, cups):
    vm, r = print_case(vm_for, f"ipp://{cups.addr}:{cups.port}/printers/nothere")
    check(r.startswith("not printed") and ("no such printer" in r or "0x0406" in r), r)


@case("print/ipp-nothing-listening")
def _(vm_for):
    vm, r = print_case(vm_for, f"ipp://10.0.2.2:{free_port()}/printers/x")
    check(r.startswith("not printed") and "refused" in r, r)


@case("print/jetdirect-pcl")
def _(vm_for):
    jd = JetDirect()
    job = pcl_job(500_000, 3)
    vm, r = print_case(vm_for, f"socket://10.0.2.2:{jd.port}", ["\\\\job.pcl"], {"job.pcl": job}, nic="rtl8139")
    check(r.startswith("printed ("), r)
    time.sleep(1)
    check(len(jd.jobs) == 1, f"{len(jd.jobs)} connections")
    want = UEL + b"@PJL ENTER LANGUAGE = PCL\r\n" + job + UEL
    check(jd.jobs[0] == want, f"the printer got {len(jd.jobs[0])} bytes of {len(want)}")
    jd.close()


@case("print/jetdirect-slow-printer")
def _(vm_for):
    # a printer that takes its data slowly (a small receive window): the job waits for it
    jd = JetDirect(slow=0.02)
    job = pcl_job(300_000, 4)
    vm, r = print_case(vm_for, f"socket://10.0.2.2:{jd.port}", ["\\\\job.pcl"], {"job.pcl": job}, nic="e1000e")
    check(r.startswith("printed ("), r)
    time.sleep(1)
    check(jd.jobs and jd.jobs[0].endswith(job + UEL), f"the printer got {len(jd.jobs[0]) if jd.jobs else 0} bytes")
    jd.close()


@case("print/jetdirect-pdf")
def _(vm_for):
    jd = JetDirect()
    vm, r = print_case(vm_for, f"socket://10.0.2.2:{jd.port}?format=pdf")
    check(r.startswith("printed ("), r)
    time.sleep(1)
    check(jd.jobs and jd.jobs[0].startswith(UEL + b"@PJL ENTER LANGUAGE = PDF\r\n%PDF"), "not a PDF job")
    jd.close()


@case("print/jetdirect-printer-hangs-up")
def _(vm_for):
    # the printer closes the connection in the middle of the job: reported, not hung
    jd = JetDirect(close_after=100_000)
    vm, r = print_case(vm_for, f"socket://10.0.2.2:{jd.port}", ["\\\\job.pcl"], {"job.pcl": pcl_job(1_000_000, 5)})
    check(r.startswith("not printed"), r)
    jd.close()


@case("print/jetdirect-unreachable")
def _(vm_for):
    vm, r = print_case(vm_for, "socket://10.0.2.77:9100")
    check(r.startswith("not printed") and "ARP" in r, r)


# -------------------------------------------------------------------------------- first boot

def make_payload(seed):
    """An installation archive: settings, a raw virtual disk with data here and there, fonts
    in a deep directory (GNU long name), a large file, nested folders."""
    r = random.Random(seed)
    files = {}
    files["config.toml"] = b'[machine]\ndisk = "GVWIN001.DSK"\n\n[display]\nwidth = 1024\nheight = 768\n'
    disk = bytearray(512 * 40000)
    for _ in range(300):
        p = r.randrange(40000)
        disk[p * 512:(p + 1) * 512] = bytes(r.randrange(256) for _ in range(512))
    files["GVWIN001.DSK"] = bytes(disk)
    files["KEYBD.DAT"] = b"; keyboard\n" * 100
    deep = "FONTS/" + "a-deep-directory-name-that-needs-a-gnu-long-name-header-in-tar/" * 2
    files[deep + "XEROX.TTF"] = bytes(r.randrange(256) for _ in range(70000))
    files["W4WFILT.DLL"] = os.urandom(5 * 1024 * 1024)
    for i in range(40):
        files[f"HELP/PAGE{i:03}.TXT"] = f"page {i}\n".encode() * r.randrange(1, 2000)
    return files


def tar_xz(files, preset=1):
    import io
    b = io.BytesIO()
    with tarfile.open(fileobj=b, mode="w", format=tarfile.GNU_FORMAT) as t:
        for name, data in files.items():
            ti = tarfile.TarInfo(name)
            ti.size = len(data)
            ti.mode = 0o644
            t.addfile(ti, io.BytesIO(data))
    return lzma.compress(b.getvalue(), preset=preset)


def fat_image(path, size_mb, files):
    subprocess.run(["truncate", "-s", f"{size_mb}M", path], check=True)
    subprocess.run(["mkfs.fat", "-F", "32", "-n", "GVWINESP", path], check=True, capture_output=True)
    for name, data in files.items():
        tmp = path + ".f"
        with open(tmp, "wb") as f:
            f.write(data)
        subprocess.run(["mcopy", "-i", path, tmp, "::" + name], check=True)
        os.remove(tmp)


def fat_read(path, name):
    tmp = path + ".out"
    r = subprocess.run(["mcopy", "-n", "-i", path, "::" + name, tmp], capture_output=True)
    if r.returncode != 0:
        return None
    with open(tmp, "rb") as f:
        d = f.read()
    os.remove(tmp)
    return d


def fat_list(path):
    r = subprocess.run(["mdir", "-/", "-b", "-i", path, "::"], capture_output=True, text=True)
    return r.stdout


def container_pages(c):
    """The raw disk a GVWDSK container holds (crates/pilotfs/src/page.rs)."""
    import struct
    block_pages, _, pages, table_off = struct.unpack_from("<IIQQ", c, 8)
    out = bytearray(pages * 512)
    for b in range((pages + block_pages - 1) // block_pages):
        off = struct.unpack_from("<Q", c, table_off + 8 * b)[0]
        if off:
            n = min(block_pages, pages - b * block_pages) * 512
            out[b * block_pages * 512:b * block_pages * 512 + n] = c[off:off + n]
    return bytes(out)


def verify_install(img, files):
    listing = fat_list(img)
    check(".part" not in listing.lower(), f"a .part file was left: {[l for l in listing.splitlines() if '.part' in l.lower()]}")
    check("unpacking" not in listing.lower(), "UNPACKING.TXT left behind")
    for name, data in files.items():
        if name == "config.toml":
            # rewritten on first boot (the window size dropped)
            got = fat_read(img, "GVWIN/config.toml")
            check(got and b"GVWIN001.DSK" in got and not re.search(rb"(?m)^\s*(width|height)\s*=", got),
                  f"config.toml: {got!r}")
            continue
        if name == "GVWIN001.DSK":
            got = fat_read(img, "GVWIN/GVWIN001.DSK")
            check(got is not None, "no disk")
            check(got[:8] == b"GVWDSK\0\x01", "the disk was not made a container")
            check(container_pages(got) == data, "the disk container's pages differ from the disk")
            check(len(got) < len(data) // 2, f"disk container {len(got)} bytes of {len(data)}")
            continue
        got = fat_read(img, "GVWIN/" + name)
        check(got == data, f"{name}: {'missing' if got is None else f'{len(got)} bytes differ from {len(data)}'}")


def boot_unpack(vm_for, img, wait_for):
    vm = vm_for(["-device", "qemu-xhci,id=hc", "-device", "usb-kbd,id=k1,bus=hc.0"], ["gvwin.efi"], image=img)
    vm.start()
    # (or any message the program stops with, so that a failure is not a 15-minute wait)
    m = vm.wait(f"{wait_for}|GlobalView: unpacking .*|Press a key to return", 900)
    check(re.search(wait_for, m.group(0)) or re.search(wait_for, vm.text()), f"the program stopped: {m.group(0)}")
    # the program waits for a key after its message
    time.sleep(1)
    vm.key("ret", "k1")
    vm.wait(PROMPT, 120, m.end())
    vm.stop()
    return vm.text()


@case("unpack/complete-then-again")
def _(vm_for, work):
    files = make_payload(1)
    img = os.path.join(work, "esp.img")
    fat_image(img, 400, {"gvwin.efi": open(vm_for.efi, "rb").read(), "startup.nsh": b"fs0:\r\ngvwin.efi\r\n",
                         "gvwin-data.tar.xz": tar_xz(files)})
    t = boot_unpack(vm_for, img, r"GVWIN\.GRM")
    check("first boot:" in t, "no first-boot line in the log")
    verify_install(img, files)
    # a second boot finds the installation and unpacks nothing
    t = boot_unpack(vm_for, img, r"GVWIN\.GRM")
    check("setting up" not in t, "unpacked again")


@case("unpack/truncated-then-complete")
def _(vm_for, work):
    files = make_payload(2)
    whole = tar_xz(files)
    img = os.path.join(work, "esp.img")
    fat_image(img, 400, {"gvwin.efi": open(vm_for.efi, "rb").read(), "startup.nsh": b"fs0:\r\ngvwin.efi\r\n",
                         "gvwin-data.tar.xz": whole[:len(whole) * 2 // 3]})
    boot_unpack(vm_for, img, r"damaged or incomplete")
    # what was unpacked stays (complete files only), marked as unfinished
    check(fat_read(img, "GVWIN/UNPACKING.TXT") is not None, "a truncated archive left no UNPACKING.TXT")
    subprocess.run(["mdel", "-i", img, "::gvwin-data.tar.xz"], check=True)
    tmp = img + ".a"
    open(tmp, "wb").write(whole)
    subprocess.run(["mcopy", "-i", img, tmp, "::gvwin-data.tar.xz"], check=True)
    boot_unpack(vm_for, img, r"GVWIN\.GRM")
    verify_install(img, files)


@case("unpack/damaged-header")
def _(vm_for, work):
    import io
    files = {"config.toml": b'[machine]\ndisk = "D.DSK"\n', "D.DSK": bytes(512 * 100), "X.TXT": b"x" * 3000}
    b = io.BytesIO()
    with tarfile.open(fileobj=b, mode="w", format=tarfile.GNU_FORMAT) as t:
        for name, data in files.items():
            ti = tarfile.TarInfo(name)
            ti.size = len(data)
            t.addfile(ti, io.BytesIO(data))
    raw = bytearray(b.getvalue())
    # the third header's size field changed
    third = raw.find(b"X.TXT")
    raw[third + 124 + 5] ^= 0x01
    img = os.path.join(work, "esp.img")
    fat_image(img, 64, {"gvwin.efi": open(vm_for.efi, "rb").read(), "startup.nsh": b"fs0:\r\ngvwin.efi\r\n",
                        "gvwin-data.tar.xz": lzma.compress(bytes(raw))})
    boot_unpack(vm_for, img, r"checksum is wrong")


@case("unpack/not-xz")
def _(vm_for, work):
    img = os.path.join(work, "esp.img")
    fat_image(img, 64, {"gvwin.efi": open(vm_for.efi, "rb").read(), "startup.nsh": b"fs0:\r\ngvwin.efi\r\n",
                        "gvwin-data.tar.xz": os.urandom(100000)})
    boot_unpack(vm_for, img, r"damaged or incomplete")


@case("unpack/disk-full")
def _(vm_for, work):
    files = make_payload(3)
    files["BIG.BIN"] = os.urandom(30 * 1024 * 1024)
    img = os.path.join(work, "esp.img")
    # room for the archive, not for what is in it
    fat_image(img, 40, {"gvwin.efi": open(vm_for.efi, "rb").read(), "startup.nsh": b"fs0:\r\ngvwin.efi\r\n",
                        "gvwin-data.tar.xz": tar_xz(files, preset=0)})
    t = boot_unpack(vm_for, img, r"GlobalView: .*(unpacking|No space|full|Volume|error|Error).*")
    check("panicked" not in t, "panic")


# ------------------------------------------------------------------------------------- run

def run_case(name, f, kw, efi, root, keep):
    work = os.path.join(root, re.sub(r"[^\w.-]+", "_", name))
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    vms = []
    hub = Hub() if kw.get("hub") else None
    cups = None
    notes = []

    def vm_for(args, startup, image=None, esp_usb=None, files=None):
        vm = VM(name, os.path.join(work, f"vm{len(vms)}"), efi, args, startup, files=files, image=image, esp_usb=esp_usb)
        vm.log = notes.append
        vms.append(vm)
        return vm
    vm_for.efi = efi
    t = time.time()
    try:
        a = {}
        if hub:
            a["hub"] = hub
        if kw.get("cups"):
            if not shutil.which("cupsd"):
                raise Fail("CUPS (cupsd) is not installed")
            cups = Cups()
            a["cups"] = cups
        if "work" in f.__code__.co_varnames[:f.__code__.co_argcount]:
            a["work"] = work
        if "setup" in kw:
            # the same case under several settings (UEFI shell lines before the program)
            a["setup"] = kw["setup"]
        f(vm_for, **a)
        ok, why = True, ""
    except Fail as e:
        ok, why = False, str(e)
    except Exception:
        ok, why = False, traceback.format_exc()
    finally:
        for vm in vms:
            vm.stop()
        if hub:
            hub.close()
        if cups:
            cups.close()
    if not ok:
        for i, vm in enumerate(vms):
            tail = "\n".join([l for l in vm.text().splitlines() if l.strip()][-30:])
            why += f"\n   --- vm{i} serial tail ({vm.serial}):\n" + "\n".join("   | " + l for l in tail.splitlines())
    elif not keep:
        shutil.rmtree(work, ignore_errors=True)
    return name, ok, why, time.time() - t, notes


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--efi", default=os.path.join(HERE, "target/x86_64-unknown-uefi/release/gvwin-uefi.efi"))
    ap.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) - 1))
    ap.add_argument("--only", nargs="*", default=[])
    ap.add_argument("--list", action="store_true")
    ap.add_argument("--keep", action="store_true", help="keep the work directories of passing cases")
    ap.add_argument("--work", default=os.path.join(HERE, "target/uefi-matrix"))
    a = ap.parse_args()
    cases = [c for c in CASES if not a.only or any(o in c[0] for o in a.only)]
    if a.list:
        print("\n".join(c[0] for c in cases))
        return
    os.makedirs(a.work, exist_ok=True)
    print(f"{len(cases)} cases, {a.jobs} at a time", flush=True)
    results = []
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        futs = [ex.submit(run_case, n, f, kw, a.efi, a.work, a.keep) for n, f, kw in cases]
        for fu in cf.as_completed(futs):
            name, ok, why, secs, notes = fu.result()
            results.append((name, ok))
            print(f"{'PASS' if ok else 'FAIL'} {name} ({secs:.0f} s)" + "".join(f"\n   {n}" for n in notes), flush=True)
            if not ok:
                print("   " + why.replace("\n", "\n   "), flush=True)
    bad = [n for n, ok in results if not ok]
    print(f"\n{len(results) - len(bad)} passed, {len(bad)} failed" + "".join(f"\n  FAIL {n}" for n in sorted(bad)))
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()

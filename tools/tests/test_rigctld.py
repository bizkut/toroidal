"""tools/rigctld.py, the Hamlib bridge, against a fake radio: no radio, no Hamlib needed.

    python3 -m unittest discover -s tools/tests -p test_rigctld.py

The fake radio speaks the link's frames (COBS, CRC) to the real ferrite_link.Link, answers HELLO, AUTH, STATE, SLOT
and KEY as ferrite-app's link.rs does (the refusals' texts are its), holds every answer while keyed on the cable as
a tx build does (TX-43), and unkeys by itself 2 s after the last keepalive (LINK-20). Clients talk to the bridge over
real sockets; the reply bytes are compared exactly. The keepalive and idle-unkey timing run on a fake clock; the exit
guarantee runs the bridge as a process and signals it.
"""
import os
import re
import signal
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import unittest
from unittest import mock

TOOLS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
REPO = os.path.join(TOOLS, "..")
sys.path.insert(0, TOOLS)
import ferrite_link as fl  # noqa: E402
import rigctld as rd  # noqa: E402

BUILD_RX, BUILD_TX, BUILD_TX_DRY = 0, 1, 2  # LINK-35's build byte kinds


class FakeRadio:
    """The radio's side of the link, for the bridge's requests."""

    def __init__(self, build=BUILD_TX, cable=True, clock=time.monotonic, may_write=True):
        self.build, self.cable, self.clock, self.may_write = build, cable, clock, may_write
        self.slots = [{"vfo": 14_550_000, "mode": 0, "ch": None, "ch_freq": 0, "open": False, "signal": None}
                      for _ in range(3)]
        self.slots[1]["vfo"] = 44_600_000
        self.active = 0
        self.keyed = None
        self.alive_at = 0.0
        self.ended = b"KEY off"
        self.refuse_key = None
        self.frames = []  # (type, payload) as they came
        self.keys = []  # remote PTT actions (0 off, 1 on, 2 keepalive) as they came
        self.inbuf = b""
        self.out = []
        self.lock = threading.Lock()

    @property
    def held(self):
        """TX-43: a tx build on the cable sends nothing while keyed (tx-dry does)."""
        return self.cable and self.keyed is not None and self.build != BUILD_TX_DRY

    def feed(self, data):
        with self.lock:
            self.watchdog()
            self.inbuf += data
            while b"\0" in self.inbuf:
                raw, _, self.inbuf = self.inbuf.partition(b"\0")
                try:
                    f = fl.cobs_decode(raw) if raw else b""
                except ValueError:
                    continue
                if len(f) < 4 or fl.crc16(f[:-2]) != struct.unpack("<H", f[-2:])[0]:
                    continue  # the Ctrl-C and the syncs Link sends first
                ty, seq, p = f[0], f[1], bytes(f[2:-2])
                self.frames.append((ty, p))
                status, rest = self.handle(ty, p)
                body = bytes([ty | 0x80, seq, status]) + rest
                self.out.append(fl.cobs_encode(body + struct.pack("<H", fl.crc16(body))) + b"\0")

    def take(self):
        with self.lock:
            self.watchdog()
            if self.held:
                return b""
            out, self.out = b"".join(self.out), []
            return out

    def watchdog(self):
        """LINK-20: no keepalive for 2 s, no transmit (a cut)."""
        if self.keyed is not None and self.clock() - self.alive_at > 2.0:
            self.keyed, self.ended = None, b"no keepalive"

    def end_tx(self, why):
        """The radio ends the transmission itself (its PTT, its timeout)."""
        with self.lock:
            self.keyed, self.ended = None, why

    def handle(self, ty, p):
        if ty == fl.HELLO:
            ver = b"0.9.20"
            return 0, bytes([fl.PROTOCOL, 240, int(self.may_write), len(ver)]) + ver + bytes([self.build, 0])
        if ty == fl.AUTH:
            self.may_write = True
            return 0, b""
        if ty == fl.STATE:
            return 0, self.record()
        if ty == fl.SLOT:
            return self.slot(p)
        if ty == fl.KEY and p[:1] == bytes([fl.PTT]):
            return self.key(p)
        return 2, b""

    def tuned(self, s):
        sl = self.slots[s]
        return sl["ch_freq"] if sl["ch"] is not None else sl["vfo"]

    def record(self):
        b = bytearray([1, self.active, rd.ST_TX if self.keyed is not None else 0, 80]) + struct.pack("<H", 7400)
        b += bytes([0, 0]) + struct.pack("<ii", 2**31 - 1, 2**31 - 1)
        for i, sl in enumerate(self.slots):
            on_ch = sl["ch"] is not None
            flags = (rd.SL_ON_CHANNEL if on_ch else 0) | (rd.SL_OPEN if sl["open"] else 0) \
                | (rd.SL_TRANSMITTING if self.keyed == i else 0)
            sig = sl["signal"] if sl["open"] else rd.NO_SIGNAL
            b += struct.pack("<BHHIBBh", flags, sl["ch"] if on_ch else 0xFFFF, 0 if on_ch else 0xFFFF,
                             self.tuned(i), sl["mode"], 0, sig) + bytes(16)
        return bytes(b)

    def slot(self, p):
        """LINK-33 as link.rs `slot` and slotctl's `slot_apply` take it (frequency, mode and V/M only)."""
        s = p[0]
        if s > 2:
            return 3, b""
        mask, rest = (p[1] if len(p) > 1 else 0), p[2:]
        freq = mode = None
        if mask & rd.SLOT_FREQ:
            freq, rest = struct.unpack("<I", rest[:4])[0], rest[4:]
        if mask & rd.SLOT_MODE:
            mode, rest = rest[0], rest[1:]
        if rest or mask & ~(rd.SLOT_FREQ | rd.SLOT_MODE | rd.SLOT_VFO):
            return 3, b""
        sl, vfo = self.slots[s], bool(mask & rd.SLOT_VFO)
        if mode is not None and mode not in (0, 1, 2, 6, 7):
            return 9, b"mode: fm, nfm, am, nam or wfm"
        if mask:
            if self.keyed is not None:
                return 9, b"transmitting: nothing changes while keyed (TX-22)"
            if freq is not None:
                if sl["ch"] is not None and not vfo:
                    return 9, b"the slot is on a channel: add vfo to tune its VFO"
                if freq < 1_800_000:
                    return 9, b"< 18 MHz: HF mode, MENU 0 3 3"
                if not any(lo <= freq <= hi for lo, hi in ((1_800_000, 63_000_000), (75_600_000, 130_000_000))):
                    return 9, b"Can't tune: 18-630, 756-1300 MHz"
        if vfo:
            sl["ch"] = None  # V/M: the VFO keeps its own frequency
        if freq is not None:
            sl["vfo"] = freq
        if mode is not None:
            sl["mode"] = mode
        ch = sl["ch"] if sl["ch"] is not None else 0xFFFF
        return 0, struct.pack("<BBHIBBHHiB", s, int(self.active == s), ch, self.tuned(s), sl["mode"], 0, 0, 0, 0, 0)

    def key(self, p):
        """LINK-20 as remote.rs answers it."""
        act = p[1] if len(p) > 1 else None
        self.keys.append((act, self.clock()))
        if act == fl.PTT_OFF:
            if self.keyed is not None:
                self.keyed, self.ended = None, b"KEY off"
            return 0, b""
        if act == fl.PTT_ON:
            if self.build == BUILD_RX:
                return 9, b"receive-only build"
            if self.refuse_key:
                return 9, self.refuse_key
            self.keyed, self.alive_at = self.active, self.clock()
            return 0, bytes([self.active])
        if act == fl.PTT_ALIVE:
            if self.keyed is None:
                return 9, self.ended
            self.alive_at = self.clock()
            return 0, b""
        return 3, b""

    def actions(self, act):
        return [t for a, t in self.keys if a == act]


class FakePort:
    """ferrite_link's port interface, straight into a FakeRadio."""

    def __init__(self, radio):
        self.radio = radio
        self.slow = not radio.cable
        self.buf = bytearray()

    def write(self, b):
        self.radio.feed(bytes(b))

    def read(self):
        return self.radio.take()

    def close(self):
        pass


class Clock:
    def __init__(self, t=100.0):
        self.t = t

    def __call__(self):
        return self.t


def make_rig(radio, **kw):
    with mock.patch.object(fl.time, "sleep"):  # Link's Ctrl-C pause, 0.3 s each
        link = fl.Link(FakePort(radio))
    logs = []
    rig = rd.Rig(link, log=logs.append, **kw)
    rig.state_ttl = 0  # every read asks: the tests change the fake radio between commands
    rig.key_wait = 0.3
    return rig, logs


class Bridge:
    """A bridge on an ephemeral port, its rig on a FakeRadio, and its clients."""

    def __init__(self, radio=None, vfo_opt=False, **kw):
        self.radio = radio or FakeRadio()
        self.rig, self.logs = make_rig(self.radio, **kw)
        self.rig.connect()
        self.server = rd.Server(self.rig, "127.0.0.1", 0, log=self.logs.append, vfo_opt=vfo_opt)
        self.server.start()
        self.clients = []

    def client(self):
        c = Client(self.server.addr)
        self.clients.append(c)
        return c

    def close(self):
        for c in self.clients:
            c.close()
        self.rig.close()
        self.server.close()


class Client:
    def __init__(self, addr):
        self.s = socket.create_connection(addr, timeout=5)
        self.buf = b""

    def cmd(self, line, lines=1):
        """Send a line; the reply's bytes, `lines` lines of them (and nothing after)."""
        self.s.sendall(line.encode() + b"\n")
        while self.buf.count(b"\n") < lines:
            got = self.s.recv(4096)
            if not got:
                break
            self.buf += got
        out, self.buf = self.buf, b""
        return out

    def closed(self):
        """True once the bridge has closed the connection (after what it sent last)."""
        try:
            while self.s.recv(4096):
                pass
            return True
        except socket.timeout:
            return False

    def close(self):
        self.s.close()


def wait_for(cond, timeout=3.0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if cond():
            return True
        time.sleep(0.01)
    return cond()


class Base(unittest.TestCase):
    radio_kw = {}
    rig_kw = {}

    def setUp(self):
        self.b = Bridge(FakeRadio(**self.radio_kw), **self.rig_kw)
        self.radio = self.b.radio
        self.c = self.b.client()

    def tearDown(self):
        self.b.close()

    def slot_frames(self):
        return [p for ty, p in self.radio.frames if ty == fl.SLOT]


class Frequency(Base):
    def test_get(self):
        self.assertEqual(self.c.cmd("f"), b"145500000\n")

    def test_set_tunes_the_active_slot(self):
        self.radio.active = 1
        self.assertEqual(self.c.cmd("F 146520000"), b"RPRT 0\n")
        self.assertEqual(self.slot_frames()[-1], bytes([1, rd.SLOT_FREQ | rd.SLOT_VFO]) + struct.pack("<I", 14_652_000))
        self.assertEqual(self.radio.slots[1]["vfo"], 14_652_000)
        self.assertEqual(self.radio.slots[0]["vfo"], 14_550_000, "only the active slot")
        self.assertEqual(self.c.cmd("f"), b"146520000\n")
        self.assertEqual(self.c.cmd("\\set_freq 146520000.0"), b"RPRT 0\n", "the long form, a float")

    def test_10hz_steps(self):
        self.c.cmd("F 146520004")
        self.assertEqual(self.radio.slots[0]["vfo"], 14_652_000)
        self.c.cmd("F 146520005")
        self.assertEqual(self.radio.slots[0]["vfo"], 14_652_001)

    def test_a_channel_slot_goes_to_its_vfo(self):
        self.radio.slots[0].update(ch=11, ch_freq=14_694_000)
        self.assertEqual(self.c.cmd("f"), b"146940000\n")
        self.assertEqual(self.c.cmd("F 145000000"), b"RPRT 0\n")
        self.assertIsNone(self.radio.slots[0]["ch"])
        self.assertEqual(self.radio.slots[0]["vfo"], 14_500_000)
        self.assertTrue(any("left channel 12 for its VFO" in m for m in self.b.logs), self.b.logs)

    def test_refused_is_an_error_not_a_clamp(self):
        for hz in ("10000000", "700000000", "1400000000"):
            self.assertEqual(self.c.cmd(f"F {hz}"), b"RPRT -9\n", hz)
        self.assertEqual(self.radio.slots[0]["vfo"], 14_550_000)
        self.assertTrue(any("Can't tune: 18-630, 756-1300 MHz" in m for m in self.b.logs), self.b.logs)

    def test_bad_arguments(self):
        for line in ("F", "F abc", "F -5", "F nan", "F 1e20"):
            self.assertEqual(self.c.cmd(line), b"RPRT -1\n", line)
        self.assertEqual(self.slot_frames(), [])


class Mode(Base):
    def test_get(self):
        self.assertEqual(self.c.cmd("m"), b"FM\n25000\n")
        self.radio.slots[0]["mode"] = 7
        self.assertEqual(self.c.cmd("m"), b"AMN\n12500\n")

    def test_set_each(self):
        for tok, mode in (("FMN", 1), ("AM", 2), ("AMN", 7), ("WFM", 6), ("FM", 0)):
            self.assertEqual(self.c.cmd(f"M {tok} 0"), b"RPRT 0\n", tok)
            self.assertEqual(self.radio.slots[0]["mode"], mode, tok)
            self.assertEqual(self.slot_frames()[-1], bytes([0, rd.SLOT_MODE | rd.SLOT_VFO, mode]), tok)
        self.assertEqual(self.c.cmd("M FMN"), b"RPRT 0\n", "no passband")
        self.assertEqual(self.c.cmd("M FM -1"), b"RPRT 0\n", "RIG_PASSBAND_NOCHANGE")

    def test_refused(self):
        for line in ("M USB 2400", "M LSB 0", "M CW 500", "M PKTFM 0", "M fm 0", "M FM abc", "M"):
            self.assertEqual(self.c.cmd(line), b"RPRT -1\n", line)
        self.assertEqual(self.slot_frames(), [])

    def test_list(self):
        self.assertEqual(self.c.cmd("M ?"), b"AM FM WFM FMN AMN\n")

    def test_same_mode_leaves_a_channel_alone(self):
        self.radio.slots[0].update(ch=11, ch_freq=14_694_000)
        self.assertEqual(self.c.cmd("M FM 0"), b"RPRT 0\n")
        self.assertEqual(self.slot_frames(), [])
        self.assertEqual(self.radio.slots[0]["ch"], 11)

    def test_on_a_channel_the_vfo_takes_its_frequency(self):
        self.radio.slots[0].update(ch=11, ch_freq=14_694_000)
        self.assertEqual(self.c.cmd("M FMN 0"), b"RPRT 0\n")
        self.assertEqual(self.slot_frames()[-1],
                         bytes([0, rd.SLOT_FREQ | rd.SLOT_MODE | rd.SLOT_VFO]) + struct.pack("<IB", 14_694_000, 1))
        self.assertEqual((self.radio.slots[0]["ch"], self.radio.slots[0]["vfo"]), (None, 14_694_000))


class Fixed(Base):
    def test_vfo(self):
        self.assertEqual(self.c.cmd("v"), b"VFOA\n")
        self.assertEqual(self.c.cmd("V VFOA"), b"RPRT 0\n")
        self.assertEqual(self.c.cmd("V currVFO"), b"RPRT 0\n")
        self.assertEqual(self.c.cmd("V VFOB"), b"RPRT -1\n")

    def test_split(self):
        self.assertEqual(self.c.cmd("s", 2), b"0\nVFOA\n")
        self.assertEqual(self.c.cmd("S 0 VFOA"), b"RPRT 0\n")
        self.assertEqual(self.c.cmd("S 1 VFOB"), b"RPRT -11\n")

    def test_powerstat_chk_vfo_lock_mode(self):
        self.assertEqual(self.c.cmd("\\get_powerstat"), b"1\n")
        self.assertEqual(self.c.cmd("\\chk_vfo"), b"0\n")
        self.assertEqual(self.c.cmd("+\\chk_vfo"), b"ChkVFO: 0\n")
        self.assertEqual(self.c.cmd("\\get_lock_mode", 2), b"0\nRPRT 0\n",
                         "as Hamlib 4's rigctld; NET rigctl reads both")
        self.assertEqual(self.c.cmd("+\\get_lock_mode", 3), b"get_lock_mode:\nLocked: 0\nRPRT 0\n")
        self.assertEqual(self.c.cmd("\\set_lock_mode 0"), b"RPRT 0\n")
        self.assertEqual(self.c.cmd("\\set_lock_mode 1"), b"RPRT -11\n")
        self.assertEqual(self.c.cmd("\\set_vfo_opt 2"), b"RPRT -1\n")
        self.assertEqual(self.c.cmd("\\set_vfo_opt 1"), b"RPRT 0\n")
        self.assertEqual(self.c.cmd("\\chk_vfo"), b"1\n")
        self.assertEqual(self.c.cmd("M VFOA FMN"), b"RPRT 0\n", "in VFO mode the VFO is always first")
        self.assertEqual(self.c.cmd("\\set_vfo_opt 0"), b"RPRT 0\n")

    def test_vfo_mode_prefix(self):
        self.assertEqual(self.c.cmd("f VFOA"), b"145500000\n")
        self.assertEqual(self.c.cmd("F currVFO 146520000"), b"RPRT 0\n")
        self.assertEqual(self.c.cmd("f VFOB"), b"RPRT -1\n")

    def test_unavailable_and_unknown(self):
        for line in ("j", "J 100", "\\get_rit", "\\send_morse CQ", "L SQL 0.5", "\\set_level AF 0.5", "n", "1",
                     "\\dump_caps", "u NB"):
            self.assertEqual(self.c.cmd(line), b"RPRT -11\n", line)
        for line in ("\\no_such_command", "k", "W"):
            self.assertEqual(self.c.cmd(line), b"RPRT -4\n", line)

    def test_quit(self):
        self.c.s.sendall(b"q\n")
        self.assertEqual(self.c.s.recv(64), b"RPRT 0\n", "NET rigctl's close reads it")
        self.assertTrue(self.c.closed())


class Strength(Base):
    def test_open_squelch(self):
        self.radio.slots[0].update(open=True, signal=-73)
        self.assertEqual(self.c.cmd("l STRENGTH"), b"20\n", "S9+20 above 30 MHz (S9 -93 dBm)")
        self.radio.slots[0].update(signal=-112)
        self.assertEqual(self.c.cmd("l STRENGTH"), b"-19\n")
        self.radio.slots[0].update(vfo=2_840_000, signal=-73)
        self.assertEqual(self.c.cmd("l STRENGTH"), b"0\n", "S9 is -73 dBm up to 30 MHz")
        self.assertEqual(self.c.cmd("\\get_dcd"), b"1\n")

    def test_closed_squelch_is_s0(self):
        self.assertEqual(self.c.cmd("l STRENGTH"), b"-54\n")
        self.assertEqual(self.c.cmd("\\get_dcd"), b"0\n")

    def test_other_levels(self):
        self.assertEqual(self.c.cmd("l RFPOWER"), b"RPRT -11\n")
        self.assertEqual(self.c.cmd("l ?"), b"STRENGTH\n")


class Extended(Base):
    def test_replies(self):
        self.assertEqual(self.c.cmd("+f", 3), b"get_freq:\nFrequency: 145500000\nRPRT 0\n")
        self.assertEqual(self.c.cmd("+\\get_mode", 4), b"get_mode:\nMode: FM\nPassband: 25000\nRPRT 0\n")
        self.assertEqual(self.c.cmd("+M USB 2400", 2), b"set_mode: USB 2400\nRPRT -1\n")
        self.assertEqual(self.c.cmd(";\\get_mode"), b"get_mode:;Mode: FM;Passband: 25000;RPRT 0\n")
        self.assertEqual(self.c.cmd("|F 146520000"), b"set_freq: 146520000|RPRT 0\n")
        self.assertEqual(self.c.cmd("+t", 3), b"get_ptt:\nPTT: 0\nRPRT 0\n")
        self.assertEqual(self.c.cmd("+s", 4), b"get_split_vfo:\nSplit: 0\nTX VFO: VFOA\nRPRT 0\n")
        self.assertEqual(self.c.cmd("+l STRENGTH", 3), b"get_level: STRENGTH\nLevel Value: -54\nRPRT 0\n")
        self.assertEqual(self.c.cmd("+j", 2), b"?j:\nRPRT -11\n")
        dump = self.c.cmd("+\\dump_state", len(rd.dump_state()) + 2).decode().split("\n")
        self.assertEqual((dump[0], dump[-2], dump[-1]), ("dump_state:", "RPRT 0", ""))


class DumpState(Base):
    def lines(self):
        n = len(rd.dump_state())
        return self.c.cmd("\\dump_state", n).decode().split("\n")[:-1]

    def test_as_net_rigctl_reads_it(self):
        """In the order Hamlib's NET rigctl reads protocol 1: version, model, ITU region; RX ranges, TX ranges, steps,
        filters, each list ended by zeros; RIT, XIT, IF shift, announces; preamps, attenuators; the func, level
        and parm masks; then key=value lines to `done`."""
        it = iter(self.lines())
        self.assertEqual([next(it), next(it), next(it)], ["1", "2", "0"])

        def ranges():
            out = []
            while True:
                lo, hi, modes, lp, hp, vfo, ant = next(it).split()
                if float(lo) == 0 and float(hi) == 0:
                    return out
                out.append((int(float(lo)), int(float(hi)), int(modes, 16), int(lp), int(hp), int(vfo, 16),
                            int(ant, 16)))

        def pairs():
            out = []
            while True:
                modes, v = next(it).split()
                if int(modes, 0) == 0 and int(v) == 0:
                    return out
                out.append((int(modes, 0), int(v)))

        rx, tx, steps, filters = ranges(), ranges(), pairs(), pairs()
        fm, fmn, am, amn, wfm = rd.MODE_FM, rd.MODE_FMN, rd.MODE_AM, rd.MODE_AMN, rd.MODE_WFM
        self.assertEqual([r[:3] for r in rx], [(18_000_000, 630_000_000, am | fm | fmn | amn),
                                               (64_000_000, 108_000_000, wfm),
                                               (756_000_000, 1_300_000_000, am | fm | fmn | amn)])
        self.assertEqual([(r[0], r[1]) for r in tx], [(18_000_000, 64_000_000), (136_000_000, 174_000_000),
                                                      (200_000_000, 260_000_000), (400_000_000, 520_000_000)])
        self.assertTrue(all(r[2] == fm | fmn for r in tx), "FM and narrow FM only: AM and WFM receive only")
        self.assertIn((am | fm | wfm | fmn | amn, 12_500), steps)
        self.assertEqual(sorted(filters), sorted([(fm, 25_000), (fmn, 12_500), (am, 25_000), (amn, 12_500),
                                                  (wfm, 200_000)]))
        self.assertEqual([next(it) for _ in range(6)], ["0"] * 6)  # RIT, XIT, IF shift, announces, preamp, att
        get_func, set_func, get_level, set_level, get_parm, set_parm = (int(next(it), 16) for _ in range(6))
        self.assertEqual(get_level, 1 << 30, "STRENGTH only")
        self.assertEqual((get_func, set_func, set_level, get_parm, set_parm), (0, 0, 0, 0, 0))
        kv = dict(line.split("=") for line in it if line != "done")
        self.assertEqual(int(kv["ptt_type"], 16), 1, "RIG_PTT_RIG: PTT by CAT")
        self.assertEqual((kv["has_get_freq"], kv["has_set_freq"], kv["has_get_vfo"]), ("1", "1", "1"))
        self.assertEqual(self.lines()[-1], "done")

    def test_layout(self):
        """Line by line as Hamlib 4.7.2's rigctld lays it out (its dummy rig, -m 1, read for the layout only): 3
        numbers; RX ranges and TX ranges of 7 fields, each list ended by 7 zeros; steps and filters (mode mask,
        Hz), each ended by `0 0`; 4 numbers (RIT, XIT, IF shift, announces); 2 number lists (preamps, attenuators);
        6 hex masks; key=value lines; `done`."""
        def kind(line):
            for k, pat in (("end7", r"0 0 0 0 0 0 0"), ("range", r"\d+\.\d{6} \d+\.\d{6} 0x[0-9a-f]+ -?\d+ -?\d+ "
                                                                    r"0x[0-9a-f]+ 0x[0-9a-f]+"),
                           ("end2", r"0 0"), ("pair", r"0x[0-9a-f]+ \d+"), ("num", r"-?\d+"),
                           ("hex", r"0x[0-9a-f]+"), ("kv", r"[A-Za-z_0-9]+=\S*"), ("done", r"done")):
                if re.fullmatch(pat, line):
                    return k
            return "?" + line
        runs = []
        for k in map(kind, self.lines()):
            if runs and runs[-1][0] == k:
                runs[-1][1] += 1
            else:
                runs.append([k, 1])
        self.assertEqual([tuple(r) for r in runs],
                         [("num", 3), ("range", 3), ("end7", 1), ("range", 4), ("end7", 1), ("pair", 14), ("end2", 1),
                          ("pair", 5), ("end2", 1), ("num", 6), ("hex", 6), ("kv", 15), ("done", 1)])
        self.assertEqual(len(self.lines()), 61)

    def test_tables_follow_the_firmware(self):
        """The ranges and steps are the repository's: a change there must change the bridge."""
        def src(path):
            with open(os.path.join(REPO, path), encoding="utf-8") as f:
                return f.read()
        rx = re.search(r"pub const RX_RANGES[^=]*=\s*\[(.*?)\];", src("crates/ferrite-core/src/freq.rs"), re.S)
        pairs = [(int(a) * 10**6, int(b) * 10**6) for a, b in re.findall(r"mhz\((\d+)\),\s*mhz\((\d+)\)", rx.group(1))]
        self.assertEqual(pairs, [(lo, hi) for lo, hi, m in rd.RX_RANGES if m != rd.MODE_WFM])
        hw = re.search(r"let hw = \[(.*?)\]", src("crates/ferrite-core/src/txplan.rs"))
        self.assertEqual([(int(a) * 10**6, int(b) * 10**6) for a, b in re.findall(r"\((\d+), (\d+)\)", hw.group(1))],
                         rd.TX_RANGES)
        steps = re.search(r"pub const STEPS[^=]*=\s*\[(.*?)\];", src("crates/ferrite-app/src/slot.rs"), re.S)
        tens = [int(v) for v in re.findall(r"\((\d+),", steps.group(1))]
        self.assertEqual([8_333 if t == 833 else t * 10 for t in tens], rd.STEPS_HZ)


class Ptt(Base):
    radio_kw = {"build": BUILD_TX_DRY}

    def test_keys_and_unkeys(self):
        self.assertEqual(self.c.cmd("t"), b"0\n")
        self.assertEqual(self.c.cmd("T 1"), b"RPRT 0\n")
        self.assertEqual(self.radio.keyed, 0)
        self.assertIn((fl.KEY, bytes([fl.PTT, fl.PTT_ON, fl.ACTIVE])), self.radio.frames)
        self.assertEqual(self.c.cmd("t"), b"1\n")
        self.assertEqual(self.c.cmd("T 0"), b"RPRT 0\n")
        self.assertIsNone(self.radio.keyed)
        self.assertEqual(self.radio.frames[-1], (fl.KEY, bytes([fl.PTT, fl.PTT_OFF])))
        self.assertEqual(self.c.cmd("t"), b"0\n")
        for v in ("2", "3"):  # TX mic, TX data: the same key-up
            self.assertEqual(self.c.cmd(f"T {v}"), b"RPRT 0\n")
            self.assertEqual(self.c.cmd("T 0"), b"RPRT 0\n")
        self.assertEqual(self.c.cmd("T 4"), b"RPRT -1\n")

    def test_refused_by_the_radio(self):
        self.radio.refuse_key = b"emergency frequency: only PTT on the radio, twice"
        self.assertEqual(self.c.cmd("T 1"), b"RPRT -9\n")
        self.assertIsNone(self.b.rig.keyed_by)
        self.assertEqual(self.c.cmd("t"), b"0\n")
        self.assertTrue(any("emergency frequency" in m for m in self.b.logs), self.b.logs)

    def test_the_radio_ends_it(self):
        clock = Clock()
        self.b.rig.clock = clock
        self.c.cmd("T 1")
        self.radio.end_tx(b"PTT on the radio")
        clock.t += 0.5
        self.b.rig.tick()  # a keepalive, refused
        self.b.rig.tick()  # its answer read
        self.assertIsNone(self.b.rig.keyed_by)
        self.assertEqual(self.c.cmd("t"), b"0\n")
        self.assertTrue(any("PTT on the radio" in m for m in self.b.logs), self.b.logs)


class NoPtt(Base):
    rig_kw = {"no_ptt": True}

    def test_never_keys(self):
        self.assertEqual(self.c.cmd("T 1"), b"RPRT -11\n")
        self.assertEqual(self.radio.actions(fl.PTT_ON), [])
        self.assertEqual(self.c.cmd("t"), b"0\n")
        self.assertEqual(self.c.cmd("T 0"), b"RPRT 0\n", "stopping is always allowed")


class ReceiveOnly(Base):
    radio_kw = {"build": BUILD_RX}

    def test_never_keys(self):
        self.assertEqual(self.b.rig.build, "receive")
        self.assertEqual(self.c.cmd("T 1"), b"RPRT -11\n")
        self.assertEqual(self.radio.actions(fl.PTT_ON), [], "nothing sent: the build can't transmit")

    def test_the_radios_refusal_passes_on(self):
        self.b.rig.build = "not given"  # a radio from before the build byte: the radio refuses
        self.assertEqual(self.c.cmd("T 1"), b"RPRT -9\n")
        self.assertIsNone(self.radio.keyed)
        self.assertTrue(any("receive-only build" in m for m in self.b.logs), self.b.logs)


class CableSilence(Base):
    """A tx build on the cable: nothing comes back while keyed (TX-43)."""

    def test_reads_from_the_last_state_sets_busy(self):
        self.radio.slots[0].update(open=True, signal=-80)
        self.assertEqual(self.c.cmd("T 1"), b"RPRT 0\n")
        self.assertTrue(self.radio.held)
        self.assertTrue(any("keyed, as far as can be told" in m for m in self.b.logs), self.b.logs)
        n = len(self.radio.frames)
        t0 = time.monotonic()
        self.assertEqual(self.c.cmd("f"), b"145500000\n")
        self.assertEqual(self.c.cmd("m", 2), b"FM\n25000\n")
        self.assertEqual(self.c.cmd("t"), b"1\n")
        self.assertEqual(self.c.cmd("l STRENGTH"), b"-54\n")
        self.assertLess(time.monotonic() - t0, 0.5, "answered at once, not waiting on the radio")
        self.assertEqual(self.c.cmd("F 146520000"), b"RPRT -14\n")
        self.assertEqual(self.c.cmd("M FMN 0"), b"RPRT -14\n")
        self.assertEqual(self.c.cmd("S 0 VFOA"), b"RPRT 0\n")
        self.assertEqual([ty for ty, _ in self.radio.frames[n:]], [], "nothing asked of a silent radio")
        self.assertEqual(self.c.cmd("T 0"), b"RPRT 0\n")
        self.assertIsNone(self.radio.keyed)
        self.assertEqual(self.c.cmd("F 146520000"), b"RPRT 0\n")
        self.assertEqual(self.c.cmd("f"), b"146520000\n")


class Keepalive(unittest.TestCase):
    def test_every_half_second_on_the_radios_clock(self):
        clock = Clock()
        radio = FakeRadio(build=BUILD_TX_DRY, clock=clock)
        rig, _ = make_rig(radio, clock=clock)
        rig.connect()
        rig.set_ptt(1, True)
        k = 0
        while clock.t < 110.0:
            k += 1
            clock.t = 100.0 + k / 10
            rig.touch(1)
            rig.tick()
        alive = radio.actions(fl.PTT_ALIVE)
        self.assertEqual(len(alive), 20)
        self.assertEqual(alive[0], 100.5)
        self.assertLessEqual(max(b - a for a, b in zip(alive, alive[1:])), 0.5 + 1e-9)
        self.assertEqual(radio.keyed, 0, "the radio's 2 s watchdog never fired")

    def test_none_when_not_keyed(self):
        clock = Clock()
        radio = FakeRadio(build=BUILD_TX_DRY, clock=clock)
        rig, _ = make_rig(radio, clock=clock)
        rig.connect()
        for k in range(1, 50):
            clock.t = 100 + k / 10
            rig.tick()
        self.assertEqual(radio.keys, [])

    def test_a_dead_bridge_stops_transmitting(self):
        """No ticks (the bridge killed): the radio unkeys 2 s after the last keepalive."""
        clock = Clock()
        radio = FakeRadio(build=BUILD_TX_DRY, clock=clock)
        rig, _ = make_rig(radio, clock=clock)
        rig.connect()
        rig.set_ptt(1, True)
        clock.t += 2.1
        radio.take()
        self.assertIsNone(radio.keyed)


class IdleUnkey(Base):
    radio_kw = {"build": BUILD_TX_DRY}

    def run_until(self, clock, end, touch=None):
        while clock.t < end:
            clock.t += 0.5
            if touch:
                touch()
            self.b.rig.tick()

    def test_after_180_s_without_a_command_from_the_keyer(self):
        clock = Clock()
        self.b.rig.clock = self.radio.clock = clock
        other = self.b.client()
        self.assertEqual(self.c.cmd("T 1"), b"RPRT 0\n")
        # the other client's polls don't hold it
        self.run_until(clock, 279.5, touch=lambda: self.b.rig.touch(2))
        self.assertEqual(other.cmd("f"), b"145500000\n")
        self.assertEqual(self.radio.keyed, 0)
        self.run_until(clock, 280.0)
        self.assertIsNone(self.radio.keyed)
        self.assertEqual(other.cmd("t"), b"0\n")
        self.assertTrue(any("no command from client 1 for 180 s" in m for m in self.b.logs), self.b.logs)

    def test_each_command_from_the_keyer_restarts_it(self):
        clock = Clock()
        self.b.rig.clock = self.radio.clock = clock
        self.assertEqual(self.c.cmd("T 1"), b"RPRT 0\n")
        self.run_until(clock, 250.0)
        self.assertEqual(self.c.cmd("t"), b"1\n")
        self.run_until(clock, 429.5)
        self.assertEqual(self.radio.keyed, 0)
        self.run_until(clock, 430.0)
        self.assertIsNone(self.radio.keyed)


class Clients(Base):
    radio_kw = {"build": BUILD_TX_DRY}

    def test_two_share_the_radio(self):
        a, b = self.c, self.b.client()
        self.assertEqual(a.cmd("F 146520000"), b"RPRT 0\n")
        self.assertEqual(b.cmd("f"), b"146520000\n")
        self.assertEqual(a.cmd("T 1"), b"RPRT 0\n")
        self.assertEqual(b.cmd("T 1"), b"RPRT -14\n", "one keyer at a time")
        self.assertEqual(b.cmd("F 145000000"), b"RPRT -14\n")
        self.assertEqual(b.cmd("t"), b"1\n")
        self.assertEqual(b.cmd("T 0"), b"RPRT 0\n", "anyone may stop it")
        self.assertIsNone(self.radio.keyed)
        self.assertEqual(a.cmd("t"), b"0\n")

    def test_the_keyer_dropping_unkeys(self):
        self.assertEqual(self.c.cmd("T 1"), b"RPRT 0\n")
        self.c.close()
        self.assertTrue(wait_for(lambda: self.radio.keyed is None))
        self.assertTrue(any("client 1 disconnected" in m for m in self.b.logs), self.b.logs)

    def test_another_dropping_doesnt(self):
        other = self.b.client()
        self.assertEqual(other.cmd("f"), b"145500000\n")
        self.assertEqual(self.c.cmd("T 1"), b"RPRT 0\n")
        other.close()
        self.assertTrue(wait_for(lambda: any("client 2 gone" in m for m in self.b.logs)))
        self.assertEqual(self.radio.keyed, 0)

    def test_quit_unkeys(self):
        self.assertEqual(self.c.cmd("T 1"), b"RPRT 0\n")
        self.c.s.sendall(b"q\n")
        self.assertTrue(self.c.closed())
        self.assertTrue(wait_for(lambda: self.radio.keyed is None))

    def test_closing_unkeys_and_refuses(self):
        self.assertEqual(self.c.cmd("T 1"), b"RPRT 0\n")
        self.b.rig.close()
        self.assertIsNone(self.radio.keyed)
        self.assertEqual(self.c.cmd("T 1"), b"RPRT -11\n")


class Pin(unittest.TestCase):
    def test_auth_when_locked(self):
        radio = FakeRadio(may_write=False)
        rig, _ = make_rig(radio)
        rig.connect(pin="1234")
        self.assertIn((fl.AUTH, b"1234"), radio.frames)


@unittest.skipUnless(shutil.which("rigctl"), "rigctl (Hamlib) not on PATH")
class RealHamlib(unittest.TestCase):
    """Hamlib's own NET rigctl (rigctl -m 2) against the bridge: what it sends on open is all answered, and each
    command gives what Hamlib's rigctld would. Checked with Hamlib 4.7.2."""

    def setUp(self):
        self.b = Bridge(FakeRadio(build=BUILD_TX_DRY))
        self.b.radio.slots[0].update(open=True, signal=-80)

    def tearDown(self):
        self.b.close()

    def rigctl(self, *args, server=None):
        port = (server or self.b.server).addr[1]
        r = subprocess.run(["rigctl", "-m", "2", "-r", f"127.0.0.1:{port}", *args], capture_output=True, text=True,
                           timeout=30)
        return r.stdout + r.stderr

    def test_open_is_clean(self):
        out = self.rigctl("-vvvvv", "f")
        bad = [line for line in out.split("\n") if re.search(r"unknown value|error|timed out|read failed|Invalid",
                                                              line) and "2038" not in line]
        self.assertEqual(bad, [])
        self.assertIn("netrigctl_open: ptt_type='0x1'", out)
        self.assertIn("final timeout=10500", out)

    def test_commands(self):
        self.assertEqual(self.rigctl("f"), "145500000\n")
        self.assertEqual(self.rigctl("F", "146520000", "f"), "146520000\n")
        self.assertEqual(self.b.radio.slots[0]["vfo"], 14_652_000)
        self.assertEqual(self.rigctl("m"), "FM\n25000\n")
        # `m` in a session of its own: in the same one Hamlib answers from its cache (the set's passband, 0)
        self.assertEqual((self.rigctl("M", "FMN", "0"), self.rigctl("m")), ("", "FMN\n12500\n"))
        self.assertEqual((self.rigctl("M", "FM", "0"), self.rigctl("m")), ("", "FM\n25000\n"))
        self.assertIn("Invalid parameter", self.rigctl("M", "USB", "0"))
        self.assertEqual(self.b.radio.slots[0]["mode"], 0)
        self.assertEqual(self.rigctl("t"), "0\n")
        self.assertEqual(self.rigctl("T", "1", "t", "T", "0"), "1\n")
        self.assertEqual((len(self.b.radio.actions(fl.PTT_ON)), self.b.radio.keyed), (1, None))
        self.assertEqual(self.rigctl("v"), "VFOA\n")
        self.assertEqual(self.rigctl("s"), "0\nVFOA\n")
        self.assertEqual(self.rigctl("l", "STRENGTH"), "13\n")
        self.assertEqual(self.rigctl("get_powerstat"), "1\n")
        self.assertIn("Mode list: AM FM WFM FMN AMN", self.rigctl("dump_caps"))

    def test_vfo_mode(self):
        server = rd.Server(self.b.rig, "127.0.0.1", 0, log=self.b.logs.append, vfo_opt=True)
        server.start()
        try:
            self.assertEqual(self.rigctl("--vfo", "f", "VFOA", server=server), "145500000\n")
            self.assertEqual(self.rigctl("--vfo", "t", "VFOA", server=server), "0\n")
            self.assertEqual(self.rigctl("--vfo", "T", "VFOA", "1", "t", "VFOA", "T", "VFOA", "0", server=server),
                             "1\n")
            self.assertIn("netrigctl_open: chkvfo=1", self.rigctl("--vfo", "-vvvvv", "f", "VFOA", server=server))
        finally:
            server.close()


class TcpRadio:
    """A FakeRadio on a TCP port, as the simulator's tcp: link is: for the bridge run as a process."""

    def __init__(self, radio):
        self.radio = radio
        self.srv = socket.create_server(("127.0.0.1", 0))
        self.port = self.srv.getsockname()[1]
        self.stop = threading.Event()
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        conn, _ = self.srv.accept()
        conn.settimeout(0.01)
        with conn:
            while not self.stop.is_set():
                try:
                    got = conn.recv(4096)
                    if not got:
                        return
                    self.radio.feed(got)
                except socket.timeout:
                    pass
                out = self.radio.take()
                if out:
                    conn.sendall(out)

    def close(self):
        self.stop.set()
        self.srv.close()


class Process(unittest.TestCase):
    """The bridge as run: Ctrl-C or SIGTERM while keyed unkeys before it exits."""

    def start(self, *args):
        self.radio = FakeRadio()  # a tx build on the cable: silent while keyed
        self.tcp = TcpRadio(self.radio)
        self.p = subprocess.Popen([sys.executable, os.path.join(TOOLS, "rigctld.py"), f"tcp:127.0.0.1:{self.tcp.port}",
                                   "--listen", "127.0.0.1:0", *args], stderr=subprocess.PIPE, text=True)
        self.err = []
        for line in self.p.stderr:
            self.err.append(line)
            m = re.search(r"listening on 127\.0\.0\.1:(\d+)", line)
            if m:
                threading.Thread(target=lambda: self.err.extend(self.p.stderr), daemon=True).start()
                return Client(("127.0.0.1", int(m.group(1))))
        self.fail("".join(self.err))

    def tearDown(self):
        if self.p.poll() is None:
            self.p.kill()
            self.p.wait()
        self.p.stderr.close()
        self.tcp.close()

    def keyed_then(self, sig):
        c = self.start()
        self.assertEqual(c.cmd("f"), b"145500000\n")
        self.assertEqual(c.cmd("T 1"), b"RPRT 0\n")
        time.sleep(2.5)  # past the radio's 2 s: the ticker's keepalives hold it
        self.assertEqual(self.radio.keyed, 0, "".join(self.err))
        self.p.send_signal(sig)
        code = self.p.wait(10)
        self.assertIsNone(self.radio.keyed, "".join(self.err))
        self.assertEqual(self.radio.keys[-1][0], fl.PTT_OFF)
        c.close()
        return code

    def test_sigterm(self):
        self.assertEqual(self.keyed_then(signal.SIGTERM), 128 + signal.SIGTERM)

    def test_ctrl_c(self):
        self.assertEqual(self.keyed_then(signal.SIGINT), 0)


class Command(unittest.TestCase):
    def run_tool(self, *args):
        return subprocess.run([sys.executable, os.path.join(TOOLS, "rigctld.py"), *args], capture_output=True,
                              text=True, timeout=20)

    def test_lan_needs_the_flag(self):
        r = self.run_tool("tcp:127.0.0.1:1", "--listen", "0.0.0.0:4532")
        self.assertEqual(r.returncode, 2)
        self.assertIn("add --lan", r.stderr)

    def test_help(self):
        r = self.run_tool("--help")
        self.assertEqual(r.returncode, 0)
        self.assertIn("Toroidal", r.stdout)

    def test_listen_spec(self):
        self.assertEqual(rd.parse_listen("4534"), ("127.0.0.1", 4534))
        self.assertEqual(rd.parse_listen("[::1]:4532"), ("::1", 4532))
        self.assertTrue(rd.loopback("localhost"))
        self.assertFalse(rd.loopback("0.0.0.0"))


if __name__ == "__main__":
    unittest.main()

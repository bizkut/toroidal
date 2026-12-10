#!/usr/bin/env python3
"""rigctld for Toroidal: Hamlib programs (WSJT-X, fldigi, gpredict, rigctl) control the radio over its link.

    python3 tools/rigctld.py PORT                     # listens on 127.0.0.1:4532, as Hamlib's rigctld does
    python3 tools/rigctld.py PORT --listen 127.0.0.1:4534 --idle-unkey 120
    python3 tools/rigctld.py ble:walkie-talkie --pin 1234 --no-ptt
    python3 tools/rigctld.py PORT --listen 0.0.0.0:4532 --lan     # other machines may connect (and transmit)

    rigctl -m 2 -r 127.0.0.1:4532 f                   # then, in a program: rig "Hamlib NET rigctl" (model 2),
                                                      # network server 127.0.0.1:4532, PTT method CAT

PORT is what tools/ferrite_link.py takes: the programming cable's device, ble:NAME_OR_ADDRESS, tcp:HOST:PORT for
the simulator, a radio's name from radios.toml, or nothing for the default. No firmware change: the bridge speaks
Hamlib's rigctld protocol to its clients and the link protocol to the radio (SLOT, KEY and STATE: LINK-33, LINK-20,
LINK-67). Several programs may connect at once; they share the one radio.

What a program controls:
  - The frequency and mode of the ACTIVE slot (A, B or C, whichever the radio has active). Setting either RETUNES
    THAT SLOT: a slot on a memory channel is moved to its VFO first (V/M; the channel itself is never changed), so
    the slot no longer shows the channel after a set. Frequencies go in 10 Hz steps (rounded). A frequency or mode
    the radio refuses comes back as an error (RPRT -9), never as a nearby frequency: 18-630 and 756-1300 MHz,
    not while scanning, not the APRS slot, not in channel-only mode.
  - Modes: FM, FMN (narrow FM), AM, AMN (narrow AM) and WFM (broadcast FM, 64-108 MHz). The passband reported is
    the channel width the mode is for; the radio has no separate filter setting, so a passband given is ignored.
    USB, LSB and CW are HF mode's, which the link can't reach: refused (RPRT -1).
  - PTT (CAT): the radio keys the active slot as its PTT A would, with every transmit check (region, Extend TX,
    never an emergency frequency, not on the satellite or APRS screens; end tone and CW ID as set on the radio). A
    refusal is RPRT -9 and the radio's reason is printed here. A receive-only build, or --no-ptt: RPRT -11, and
    nothing is sent to the radio.
  - The S-meter (l STRENGTH): dB relative to S9 (S9 = -93 dBm above 30 MHz, -73 dBm below, 6 dB an S unit). The
    radio measures a signal only while its squelch is open: closed (and while transmitting) it reads -54, S0.
  - Fixed: VFO is always VFOA, split is always off, the radio is on (get_powerstat 1), the squelch state is DCD.

Transmit safety (this is a transmitter on a TCP port):
  - Keyed only by an explicit PTT command (T 1, 2 or 3). While keyed a keepalive goes to the radio every 0.5 s
    (the radio unkeys by itself 2 s after the last one: a bridge that dies or a cable pulled stops transmitting).
  - Unkeyed when the program that keyed disconnects, when it has sent no command for --idle-unkey seconds (180 by
    default, the usual digital-mode limit), and when the bridge exits for any reason (Ctrl-C, SIGTERM, SIGHUP, an
    error). Any client's T 0 unkeys; while one program holds PTT another's T 1 is refused as busy (RPRT -14).
  - On the cable the radio sends nothing while it transmits (TX-43): frequency, mode and PTT reads are answered from
    the last state read before the key-up, and every set other than PTT off is refused as busy (RPRT -14) until the
    unkey. Bluetooth answers while keyed, but the bridge treats both the same.
  - Listens on the loopback only unless --lan is given: anyone who can connect can transmit.

Commands (short and \\long forms; a leading + or other punctuation gives Hamlib's extended responses):
  f F m M v V t T s S l (STRENGTH) \\dump_state \\chk_vfo \\get_powerstat \\get_dcd \\get_lock_mode
  \\set_lock_mode 0 \\set_vfo_opt q Q. With --vfo (rigctld's -o) each command names its VFO first (VFOA).
  Other Hamlib commands: RPRT -11 (not available on this radio); an unknown command: RPRT -4.
"""
import argparse
import ipaddress
import math
import os
import signal
import socket
import struct
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ferrite_link as fl  # noqa: E402

# Hamlib's error codes (rig.h, enum rig_errcode_e), sent negated in "RPRT x"
OK, EINVAL, ENIMPL, ETIMEOUT, EIO, EPROTO, ERJCTED, ENAVAIL, BUSBUSY = 0, -1, -4, -5, -6, -8, -9, -11, -14

# Hamlib's mode bits (rmode_t) and the radio's slot modes (ferrite-app slot.rs: 0 FM, 1 NFM, 2 AM, 6 WFM, 7 NAM):
# Hamlib token, mode bit, the nominal passband in Hz (the channel width the mode is for)
MODE_AM, MODE_FM, MODE_WFM, MODE_FMN, MODE_AMN = 1 << 0, 1 << 5, 1 << 6, 1 << 21, 1 << 29
LINK_MODES = {0: ("FM", MODE_FM, 25_000), 1: ("FMN", MODE_FMN, 12_500), 2: ("AM", MODE_AM, 25_000),
              7: ("AMN", MODE_AMN, 12_500), 6: ("WFM", MODE_WFM, 200_000)}
HAMLIB_MODES = {tok: m for m, (tok, _, _) in LINK_MODES.items()}
# Read only: HF mode's (slot.rs MODES 3-5), never a slot's on the link, named honestly should one show
READ_MODES = {**LINK_MODES, 3: ("USB", 1 << 2, 0), 4: ("LSB", 1 << 3, 0), 5: ("CW", 1 << 1, 0)}
MODE_ORDER = ["AM", "FM", "WFM", "FMN", "AMN"]  # rmode_t bit order, as `M ?` lists them

# What the radio covers (ferrite-core freq.rs RX_RANGES, slot.rs's WFM on the SI4732; txplan.rs's hardware windows,
# which Extend TX opens and the region narrows; the radio decides each key-up). Hz, inclusive.
RX_RANGES = [(18_000_000, 630_000_000, MODE_AM | MODE_FM | MODE_FMN | MODE_AMN),
             (64_000_000, 108_000_000, MODE_WFM),
             (756_000_000, 1_300_000_000, MODE_AM | MODE_FM | MODE_FMN | MODE_AMN)]
TX_RANGES = [(18_000_000, 64_000_000), (136_000_000, 174_000_000), (200_000_000, 260_000_000),
             (400_000_000, 520_000_000)]
TX_MODES = MODE_FM | MODE_FMN  # AM is receive only (TX-20); WFM is the SI4732's, receive only
# The VFO steps (slot.rs STEPS, MENU 6), Hz; 8.33 kHz is 25 kHz / 3 on the radio (VFO-18.1)
STEPS_HZ = [10, 50, 100, 500, 1_000, 2_500, 5_000, 6_250, 8_333, 10_000, 12_500, 25_000, 50_000, 100_000]
ALL_MODES = MODE_AM | MODE_FM | MODE_WFM | MODE_FMN | MODE_AMN
LEVEL_STRENGTH = 1 << 30
VFO_A, ANT_1, PTT_RIG, POWER_ON = 1, 1, 1, 1

S0 = -54  # dB relative to S9: nine S units of 6 dB below it


def s9_dbm(hz):
    """IARU Region 1 R.1: S9 is -73 dBm up to 30 MHz and -93 dBm above."""
    return -73 if hz <= 30_000_000 else -93


# The link's STATE record (ferrite-core link.rs `state`, LINK-67)
ST_TX = 1
SL_ON_CHANNEL, SL_SCANNING, SL_OPEN, SL_TRANSMITTING, SL_APRS = 1, 2, 4, 8, 16
NO_SIGNAL = -32768
SLOT_FREQ, SLOT_MODE, SLOT_VFO = 1, 2, 32  # SLOT's mask (LINK-33)
NO_CHANNEL = 0xFFFF


class HamlibError(Exception):
    """A command's Hamlib error code, with why (printed by the bridge: the protocol has no place for text)."""

    def __init__(self, code, why=""):
        super().__init__(why)
        self.code = code


def parse_state(b):
    """STATE's answer (after the status) as a dict: active, flags, and each slot's flags, channel, freq (Hz), mode,
    signal (dBm or None)."""
    if len(b) < 16 + 3 * 29:
        raise HamlibError(EPROTO, f"STATE: {len(b)} bytes, a whole record is {16 + 3 * 29}")
    slots = []
    for i in range(3):
        flags, ch, _zone, f10, mode, _power, sig = struct.unpack_from("<BHHIBBh", b, 16 + 29 * i)
        slots.append({"flags": flags, "channel": ch, "freq": f10 * 10, "mode": mode,
                      "signal": None if sig == NO_SIGNAL else sig})
    return {"active": b[1], "flags": b[2], "slots": slots}


def slot_status(status, rest):
    """A refused SLOT or KEY as a Hamlib error."""
    code = {3: EINVAL, 7: BUSBUSY}.get(status, ERJCTED)
    return HamlibError(code, fl.why(status, rest))


class Rig:
    """The radio behind the bridge: one link, used under one lock by every client and the keepalive ticker.

    `clock` (seconds, monotonic) times the keepalives and the idle unkey; tests pass their own."""

    KEEPALIVE_S = 0.5  # the radio's limit is 2 s (KEEPALIVE_MS, LINK-20)
    HEARTBEAT_S = 60.0  # a STATE when nothing else went: the cable link (10 s) and Bluetooth (120 s) stay up

    def __init__(self, link, *, no_ptt=False, idle_s=180.0, clock=time.monotonic, log=None):
        self.link = link
        self.no_ptt = no_ptt
        self.idle_s = idle_s
        self.clock = clock
        self.log = log or (lambda msg: print(f"rigctld: {msg}", file=sys.stderr, flush=True))
        self.lock = threading.RLock()
        self.cable = not getattr(link.p, "slow", False)
        self.state_ttl = 0.25 if self.cable else 1.0
        self.key_wait = 0.6 if self.cable else 2.0  # KEY on's answer (a tx build on the cable holds it: TX-43)
        self.off_wait = 3.0  # KEY off's answer, after the answers held while keyed
        self.build = "not given"
        self.version = ""
        self.state = None
        self.state_at = -math.inf
        self.sent_at = clock()
        self.keyed_by = None  # the client that keyed
        self.owner_at = 0.0  # its last command
        self.alive_at = 0.0
        self.closed = False
        self.official = True

    # --- the link ---

    def connect(self, pin=None, name=b"Toroidal rigctld"):
        """HELLO (no compression: a lost frame would need a HELLO, which ends a remote transmission, LINK-20.5),
        AUTH with the PIN over Bluetooth, the fast Bluetooth rate, then the first STATE."""
        with self.lock:
            self.link.want_lz = False
            hello = self.link.hello(name)
            if not hello[2]:
                if not pin:
                    raise SystemExit("rigctld: the radio's PIN lock is on: give --pin (LINK-30)")
                self.link.ok(fl.AUTH, pin.encode("ascii"))
            fl.ble_fast(self.link)
            self.version, rest = fl.text(hello[3:])
            self.build = fl.build_name(rest)
            self.official = fl.build_official(rest)
            return self.read_state(fresh=True)

    def _send(self, ty, payload):
        seq = self.link.send(ty, payload)
        self.sent_at = self.clock()
        return seq

    def read_state(self, fresh=False):
        """The radio's state: the last one read while keyed (the cable is silent, TX-43), else a STATE at most
        `state_ttl` old."""
        with self.lock:
            if self.keyed_by is not None:
                if self.state is None:
                    raise HamlibError(ETIMEOUT, "no state read before the key-up")
                return self.state
            if not fresh and self.clock() - self.state_at < self.state_ttl:
                return self.state
            try:
                status, rest = self.link.ask(fl.STATE, b"", retry_pending=0)
            except TimeoutError as e:
                raise HamlibError(ETIMEOUT, f"{e} (keyed on the radio? the cable is silent while it transmits)")
            self.sent_at = self.clock()
            if status != 0:
                raise HamlibError(EPROTO, f"STATE: {fl.why(status, rest)}")
            self.state = parse_state(rest)
            self.state_at = self.clock()
            return self.state

    def active(self):
        st = self.read_state()
        return st["slots"][st["active"]], st

    # --- reads ---

    def get_freq(self):
        return self.active()[0]["freq"]

    def get_mode(self):
        sl = self.active()[0]
        tok, _, width = READ_MODES.get(sl["mode"], ("FM", MODE_FM, 0))
        return tok, width

    def get_ptt(self):
        with self.lock:
            if self.keyed_by is not None:
                return 1
            return 1 if self.read_state()["flags"] & ST_TX else 0

    def get_strength(self):
        with self.lock:
            if self.keyed_by is not None:
                return S0
            sl = self.active()[0]
            if sl["signal"] is None or not sl["flags"] & SL_OPEN:
                return S0
            return int(round(sl["signal"] - s9_dbm(sl["freq"])))

    def get_dcd(self):
        with self.lock:
            if self.keyed_by is not None:
                return 0
            return 1 if self.active()[0]["flags"] & SL_OPEN else 0

    # --- sets ---

    def _busy(self):
        if self.keyed_by is not None:
            raise HamlibError(BUSBUSY, "transmitting: nothing changes until PTT off (TX-22, TX-43)")

    def _slot(self, s, mask, fields, what):
        """SLOT (LINK-33) on slot `s`; the cached state follows its answer."""
        status, rest = self.link.ask(fl.SLOT, bytes([s, mask]) + fields, retry_pending=0)
        self.sent_at = self.clock()
        if status != 0:
            raise slot_status(status, rest)
        _s, active, ch, f10, mode = struct.unpack_from("<BBHIB", rest)
        sl = self.state["slots"][s]
        moved = sl["flags"] & SL_ON_CHANNEL and ch == NO_CHANNEL
        if moved:
            self.log(f"{what}: slot {'ABC'[s]} left channel {sl['channel'] + 1} for its VFO")
        sl.update(freq=f10 * 10, mode=mode, channel=ch)
        if ch == NO_CHANNEL:
            sl["flags"] &= ~SL_ON_CHANNEL
        if active:
            self.state["active"] = s

    def set_freq(self, hz):
        f10 = math.floor(hz / 10 + 0.5)
        if not 0 < f10 <= 0xFFFFFFFF:
            raise HamlibError(EINVAL, f"frequency {hz} Hz")
        with self.lock:
            self._busy()
            st = self.read_state()
            # VFO first: on a channel the slot goes to its VFO (V/M), then the VFO is tuned; nothing on a VFO
            self._slot(st["active"], SLOT_FREQ | SLOT_VFO, struct.pack("<I", f10), f"F {hz}")

    def set_mode(self, tok):
        mode = HAMLIB_MODES.get(tok)
        if mode is None:
            raise HamlibError(EINVAL, f"mode {tok}: FM, FMN, AM, AMN or WFM (USB, LSB, CW: HF mode, not on the link)")
        with self.lock:
            self._busy()
            st = self.read_state()
            sl = st["slots"][st["active"]]
            if sl["mode"] == mode:
                return  # nothing to change: a channel stays a channel
            if sl["flags"] & SL_ON_CHANNEL:
                # to the VFO at the channel's frequency (the VFO's own would retune it), then the mode
                self._slot(st["active"], SLOT_FREQ | SLOT_MODE | SLOT_VFO,
                           struct.pack("<IB", sl["freq"] // 10, mode), f"M {tok}")
            else:
                self._slot(st["active"], SLOT_MODE | SLOT_VFO, bytes([mode]), f"M {tok}")

    def set_ptt(self, client, on):
        with self.lock:
            if not on:
                if not self._unkey(f"PTT off (client {client})"):
                    raise HamlibError(ETIMEOUT, "KEY off sent; no answer within 3 s")
                return
            if self.closed:
                raise HamlibError(ENAVAIL, "the bridge is closing")
            if self.no_ptt:
                raise HamlibError(ENAVAIL, "PTT refused: --no-ptt")
            if self.build == "receive":
                raise HamlibError(ENAVAIL, "PTT refused: a receive-only build (About, MENU 0 9 8)")
            if self.keyed_by == client:
                return
            if self.keyed_by is not None:
                raise HamlibError(BUSBUSY, f"PTT held by client {self.keyed_by}")
            if self.state is None:
                self.read_state(fresh=True)  # the state the reads answer from while keyed
            self._key_on(client)

    def _key_on(self, client):
        """KEY on for the active slot (LINK-20); keepalives start at once, before its answer is in."""
        seq = self._send(fl.KEY, bytes([fl.PTT, fl.PTT_ON, fl.ACTIVE]))
        t0 = time.monotonic()
        nxt = t0 + self.KEEPALIVE_S
        got = None
        while got is None and time.monotonic() < t0 + self.key_wait:
            for t, s, status, rest in self.link.answers():
                if t == fl.KEY | 0x80 and s == seq:
                    got = (status, rest)
            if got is None and time.monotonic() >= nxt:
                self._send(fl.KEY, bytes([fl.PTT, fl.PTT_ALIVE]))
                nxt += self.KEEPALIVE_S
        if got is not None and got[0] != 0:
            self.log(f"PTT refused by the radio: {fl.why(*got)}")
            raise slot_status(*got)
        now = self.clock()
        self.keyed_by, self.owner_at, self.alive_at = client, now, now
        if got is None and not self.cable:
            self._unkey("no answer to KEY on over Bluetooth")
            raise HamlibError(ETIMEOUT, "no answer to KEY on")
        if got is not None:
            slot = got[1][0] if got[1] else None
            self.log(f"keyed: slot {'ABC'[slot] if slot is not None and slot < 3 else '?'} (client {client})")
        else:
            self.log(f"keyed, as far as can be told: the cable holds its answers while transmitting (client {client})")

    def _unkey(self, why):
        """KEY off (always `ok`, keyed or not), then its answer after the ones held while keyed. True if answered."""
        was = self.keyed_by
        self.keyed_by = None
        seq = self._send(fl.KEY, bytes([fl.PTT, fl.PTT_OFF]))
        end = time.monotonic() + self.off_wait
        done = False
        while not done and time.monotonic() < end:
            for t, s, status, rest in self.link.answers():
                if t != fl.KEY | 0x80:
                    continue
                if s == seq:
                    done = True
                elif status != 0 and was is not None:
                    self.log(f"the radio had ended the transmission: {fl.why(status, rest)}")
        self.state_at = -math.inf
        if was is not None or not done:
            self.log(f"unkeyed: {why}" + ("" if done else "; KEY off sent, no answer within 3 s"))
        return done

    # --- clients and time ---

    def touch(self, client):
        """A command from `client`: the idle unkey counts from the keying client's last one."""
        with self.lock:
            if self.keyed_by == client:
                self.owner_at = self.clock()

    def client_gone(self, client):
        with self.lock:
            if self.keyed_by == client:
                self._unkey(f"client {client} disconnected")

    def tick(self):
        """Every 0.1 s or so (the ticker thread): keepalives while keyed, the idle unkey, the radio's own end of a
        transmission (a keepalive refused: its PTT, its timeout), and a heartbeat while idle."""
        with self.lock:
            now = self.clock()
            if self.keyed_by is not None:
                for t, _s, status, rest in self.link.answers():
                    if t == fl.KEY | 0x80 and status != 0 and self.keyed_by is not None:
                        self.keyed_by = None
                        self.state_at = -math.inf
                        self.log(f"the radio ended the transmission: {fl.why(status, rest)}")
                if self.keyed_by is None:
                    return
                if now - self.owner_at >= self.idle_s:
                    self._unkey(f"no command from client {self.keyed_by} for {self.idle_s:g} s")
                    return
                if now - self.alive_at >= self.KEEPALIVE_S:
                    self._send(fl.KEY, bytes([fl.PTT, fl.PTT_ALIVE]))
                    self.alive_at = now
            elif now - self.sent_at >= self.HEARTBEAT_S:
                self.sent_at = now
                self.read_state(fresh=True)

    def close(self):
        """The bridge is ending: no more key-ups, and KEY off if keyed."""
        with self.lock:
            self.closed = True
            if self.keyed_by is not None:
                self._unkey("the bridge is exiting")


# --- the rigctld protocol ---

VFO_TOKENS = {"VFOA", "VFOB", "VFOC", "currVFO", "VFO", "MEM", "Main", "Sub", "TX", "RX"}
OUR_VFO = {"VFOA", "currVFO", "VFO", "Main", "TX", "RX"}  # one VFO, no split: they all name the active slot

# Hamlib's commands the radio has no use for (rigctld(1)): RPRT -11
UNAVAILABLE_SHORT = set("JjZzIiXxYybRrOoCcDdNnUuLPpBEeGgHhAa*_124")
UNAVAILABLE_LONG = {
    "set_rit", "get_rit", "set_xit", "get_xit", "set_split_freq", "get_split_freq", "set_split_mode",
    "get_split_mode", "set_ant", "get_ant", "send_morse", "set_rptr_shift", "get_rptr_shift", "set_rptr_offs",
    "get_rptr_offs", "set_ctcss_tone", "get_ctcss_tone", "set_dcs_code", "get_dcs_code", "set_ctcss_sql",
    "get_ctcss_sql", "set_dcs_sql", "get_dcs_sql", "set_ts", "get_ts", "set_func", "get_func", "set_level",
    "set_parm", "get_parm", "set_bank", "set_mem", "get_mem", "vfo_op", "scan", "set_channel", "get_channel",
    "set_trn", "get_trn", "reset", "set_powerstat", "send_dtmf", "recv_dtmf", "get_info", "get_rig_info",
    "get_vfo_info", "dump_caps", "power2mW", "mW2power", "set_split_freq_mode", "get_split_freq_mode",
}
SHORT = {"f": "get_freq", "F": "set_freq", "m": "get_mode", "M": "set_mode", "v": "get_vfo", "V": "set_vfo",
         "t": "get_ptt", "T": "set_ptt", "s": "get_split_vfo", "S": "set_split_vfo", "l": "get_level",
         "q": "quit", "Q": "quit"}
NARGS = {"get_freq": 0, "set_freq": 1, "get_mode": 0, "set_mode": 2, "get_vfo": 0, "set_vfo": 1, "get_ptt": 0,
         "set_ptt": 1, "get_split_vfo": 0, "set_split_vfo": 2, "get_level": 1, "get_powerstat": 0, "get_dcd": 0,
         "get_lock_mode": 0, "set_lock_mode": 1, "set_vfo_opt": 1, "dump_state": 0}
# NET rigctl's own timeout, from dump_state (ms): the slowest answers are KEY off's after a cable transmission
# (3 s) and a STATE over Bluetooth (6 s); Hamlib's default is 10000
CLIENT_TIMEOUT_MS = 10_000


def dump_state():
    """`\\dump_state`, protocol 1 (Hamlib 4's NET rigctl reads it on open): what the radio covers."""
    out = ["1", "2", "0"]  # protocol, the model (2, NET rigctl), the ITU region (unused)
    for lo, hi, modes in RX_RANGES:
        out.append(f"{lo}.000000 {hi}.000000 0x{modes:x} -1 -1 0x{VFO_A:x} 0x{ANT_1:x}")
    out.append("0 0 0 0 0 0 0")
    for lo, hi in TX_RANGES:
        out.append(f"{lo}.000000 {hi}.000000 0x{TX_MODES:x} -1 -1 0x{VFO_A:x} 0x{ANT_1:x}")
    out.append("0 0 0 0 0 0 0")
    out += [f"0x{ALL_MODES:x} {s}" for s in STEPS_HZ] + ["0 0"]
    out += [f"0x{bit:x} {width}" for _, bit, width in LINK_MODES.values()] + ["0 0"]
    out += ["0", "0", "0", "0"]  # max RIT, max XIT, max IF shift, announces
    out += ["0", "0"]  # preamps, attenuators: none
    out += ["0x0", "0x0", f"0x{LEVEL_STRENGTH:x}", "0x0", "0x0", "0x0"]  # get/set func, get/set level, get/set parm
    # key=value lines, then `done` (Hamlib 4's rigctld sends these and more; NET rigctl skips keys it doesn't know)
    out += ["vfo_ops=0x0", f"ptt_type=0x{PTT_RIG:x}", "targetable_vfo=0x0", "has_set_vfo=1", "has_get_vfo=1",
            "has_set_freq=1", "has_get_freq=1", "has_set_conf=0", "has_get_conf=0", "has_power2mW=0",
            "has_mW2power=0", "has_get_ant=0", "has_set_ant=0", f"timeout={CLIENT_TIMEOUT_MS}", "rig_model=2",
            "done"]
    return out


class Session:
    """One client's commands: a line in, the reply's bytes out (and whether to close)."""

    def __init__(self, rig, client, log, vfo_opt=False):
        self.rig, self.client, self.log = rig, client, log
        self.vfo_opt = vfo_opt  # VFO mode (--vfo, \set_vfo_opt 1): a VFO before each command's arguments

    def handle(self, line):
        line = line.strip()
        if not line:
            return b"", False
        sep = None
        if line[0] in "+;|,!$%&'()-./:<=>@[]^`{}~" and len(line) > 1:  # rigctld(1): ispunct but \ ? _ # (* is reset)
            sep, line = ("\n" if line[0] == "+" else line[0]), line[1:].lstrip()
        if line.startswith("\\"):
            name, *args = line[1:].split()
            short = None
        else:
            short, args = line[0], line[1:].split()
            name = SHORT.get(short)
        self.rig.touch(self.client)
        if name == "quit":
            return b"RPRT 0\n", True  # NET rigctl's close reads this answer
        if name == "chk_vfo":  # as Hamlib 4's rigctld: the value alone, or one `ChkVFO:` record
            return (f"ChkVFO: {int(self.vfo_opt)}\n" if sep else f"{int(self.vfo_opt)}\n").encode(), False
        if name is None and short is not None:
            name = "?" + short
        try:
            values = self.run(name, short, args)
            code = OK
        except HamlibError as e:
            values, code = None, e.code
            self.log(f"client {self.client}: {line}: RPRT {code}{': ' + str(e) if str(e) else ''}")
        except TimeoutError as e:
            values, code = None, ETIMEOUT
            self.log(f"client {self.client}: {line}: RPRT {code}: {e}")
        except OSError as e:  # the port itself failed
            values, code = None, EIO
            self.log(f"client {self.client}: {line}: RPRT {code}: {e}")
        out = self.reply(name, args, values, code, sep)
        if name == "get_lock_mode" and sep is None and code == OK:
            out += b"RPRT 0\n"  # as Hamlib 4's rigctld answers it, and NET rigctl reads it: the value, then RPRT 0
        return out, False

    def run(self, name, short, args):
        """The command's values: [(key, value)] for a get, None for a set; raises HamlibError."""
        rig = self.rig
        if name in UNAVAILABLE_LONG or (short is not None and short in UNAVAILABLE_SHORT):
            raise HamlibError(ENAVAIL, "not on this radio")
        if name not in NARGS:
            raise HamlibError(ENIMPL, "no such command")
        n = NARGS.get(name)
        if (n is not None and args and args[0] in VFO_TOKENS and (self.vfo_opt or len(args) > n)
                and name != "set_vfo"):
            vfo, args = args[0], args[1:]  # a client in VFO mode names the VFO first
            if vfo not in OUR_VFO:
                raise HamlibError(EINVAL, f"VFO {vfo}: only VFOA")
        if name == "get_freq":
            return [("Frequency", rig.get_freq())]
        if name == "set_freq":
            rig.set_freq(number(args, float))
            return None
        if name == "get_mode":
            tok, width = rig.get_mode()
            return [("Mode", tok), ("Passband", width)]
        if name == "set_mode":
            if args[:1] == ["?"]:
                return [(None, " ".join(MODE_ORDER))]
            if not args:
                raise HamlibError(EINVAL, "set_mode MODE PASSBAND")
            if len(args) > 1:
                number(args[1:], int)  # given or not, the mode sets the width
            rig.set_mode(args[0])
            return None
        if name == "get_vfo":
            return [("VFO", "VFOA")]
        if name == "set_vfo":
            if args[:1] and args[0] in OUR_VFO:
                return None
            raise HamlibError(EINVAL, f"VFO {' '.join(args)}: only VFOA")
        if name == "get_ptt":
            return [("PTT", rig.get_ptt())]
        if name == "set_ptt":
            v = number(args, int)
            if v not in (0, 1, 2, 3):
                raise HamlibError(EINVAL, f"PTT {v}: 0, 1, 2 or 3")
            rig.set_ptt(self.client, v != 0)
            return None
        if name == "get_split_vfo":
            return [("Split", 0), ("TX VFO", "VFOA")]
        if name == "set_split_vfo":
            if number(args, int) != 0:
                raise HamlibError(ENAVAIL, "no split on the link")
            return None
        if name == "get_level":
            if args[:1] == ["?"]:
                return [(None, "STRENGTH")]
            if args[:1] != ["STRENGTH"]:
                raise HamlibError(ENAVAIL, f"level {' '.join(args)}: only STRENGTH")
            return [("Level Value", rig.get_strength())]
        if name == "get_powerstat":
            return [("Power Status", POWER_ON)]
        if name == "get_dcd":
            return [("DCD", rig.get_dcd())]
        if name == "set_vfo_opt":
            v = number(args, int)
            if v not in (0, 1):
                raise HamlibError(EINVAL, "set_vfo_opt 0 or 1")
            self.vfo_opt = bool(v)
            return None
        if name == "get_lock_mode":
            return [("Locked", 0)]  # rigctld's set lock (Hamlib asks before each set_mode): never locked here
        if name == "set_lock_mode":
            if number(args, int) != 0:
                raise HamlibError(ENAVAIL, "no lock mode")
            return None
        return [(None, s) for s in dump_state()]

    @staticmethod
    def reply(name, args, values, code, sep):
        """rigctld(1)'s replies: values a line each (or RPRT x on an error, or for a set); extended: the command
        echoed, `Key: value` records and RPRT x, each record ended by the separator, RPRT by a newline."""
        if sep is None:
            if code != OK or values is None:
                return f"RPRT {code}\n".encode()
            return "".join(f"{v}\n" for _, v in values).encode()
        out = f"{name}:{' ' + ' '.join(args) if args else ''}{sep}"
        for k, v in values or []:
            out += (f"{v}" if k is None else f"{k}: {v}") + sep
        return (out + f"RPRT {code}\n").encode()


def number(args, kind):
    try:
        v = kind(args[0])
    except (IndexError, ValueError):
        raise HamlibError(EINVAL, "a number expected") from None
    if kind is float and not math.isfinite(v):
        raise HamlibError(EINVAL, "a number expected")
    return v


class Server:
    """The TCP side: a thread per client; the rig's lock keeps them in turn on the one radio."""

    def __init__(self, rig, host, port, log=None, verbose=False, vfo_opt=False):
        self.rig = rig
        self.log = log or rig.log
        self.verbose = verbose
        self.vfo_opt = vfo_opt
        family = socket.AF_INET6 if ":" in host else socket.AF_INET
        self.sock = socket.create_server((host, port), family=family)
        self.sock.settimeout(0.2)
        self.addr = self.sock.getsockname()[:2]
        self.stop = threading.Event()
        self.conns = {}
        self.next_id = 1
        self.threads = []

    def serve_forever(self):
        while not self.stop.is_set():
            try:
                conn, peer = self.sock.accept()
            except (socket.timeout, BlockingIOError):
                continue
            except OSError:
                if self.stop.is_set():
                    return
                raise
            cid, self.next_id = self.next_id, self.next_id + 1
            self.conns[cid] = conn
            th = threading.Thread(target=self.client, args=(conn, cid, peer), daemon=True)
            self.threads.append(th)
            th.start()

    def start(self):
        th = threading.Thread(target=self.serve_forever, daemon=True)
        th.start()
        return th

    def client(self, conn, cid, peer):
        self.log(f"client {cid} connected from {peer[0]}:{peer[1]}")
        sess = Session(self.rig, cid, self.log, self.vfo_opt)
        buf = b""
        conn.settimeout(0.5)
        try:
            while not self.stop.is_set():
                try:
                    got = conn.recv(4096)
                except socket.timeout:
                    continue
                if not got:
                    break
                buf += got
                done = False
                while b"\n" in buf and not done:
                    raw, _, buf = buf.partition(b"\n")
                    line = raw.decode("ascii", "replace")
                    out, done = sess.handle(line)
                    if self.verbose and line.strip():
                        self.log(f"client {cid}: {line.strip()!r} -> {out.decode('ascii', 'replace')!r}")
                    if out:
                        conn.sendall(out)
                if done:
                    break
        except OSError as e:
            self.log(f"client {cid}: {e}")
        finally:
            self.conns.pop(cid, None)
            try:
                self.rig.client_gone(cid)
            finally:
                conn.close()
                self.log(f"client {cid} gone")

    def close(self):
        self.stop.set()
        self.sock.close()
        for conn in list(self.conns.values()):
            try:
                conn.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        for th in self.threads:
            th.join(2)


def ticker(rig, stop, period=0.1):
    """The keepalive thread: rig.tick() until `stop`; a failing port is reported once, not fatal (without its
    keepalives the radio unkeys by itself)."""
    last = None
    while not stop.wait(period):
        try:
            rig.tick()
            last = None
        except (OSError, HamlibError, TimeoutError) as e:
            if str(e) != last:
                rig.log(f"link: {e}")
            last = str(e)


def parse_listen(spec):
    """HOST:PORT, [V6]:PORT or PORT (on 127.0.0.1)."""
    if spec.isdigit():
        return "127.0.0.1", int(spec)
    host, _, port = spec.rpartition(":")
    if not host or not port.isdigit():
        raise ValueError(f"--listen {spec}: HOST:PORT")
    return host.strip("[]"), int(port)


def loopback(host):
    """Whether every address `host` names is the loopback."""
    try:
        infos = socket.getaddrinfo(host, None)
    except socket.gaierror:
        return False
    return bool(infos) and all(ipaddress.ip_address(i[4][0].split("%")[0]).is_loopback for i in infos)


def main(argv=None):
    ap = argparse.ArgumentParser(prog="rigctld.py", description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("port", nargs="?", help="the radio: a cable device, ble:NAME, tcp:HOST:PORT (the simulator), a "
                    "name from radios.toml, or none for the default")
    ap.add_argument("--listen", default="127.0.0.1:4532", metavar="HOST:PORT",
                    help="where Hamlib clients connect (default 127.0.0.1:4532)")
    ap.add_argument("--lan", action="store_true",
                    help="allow a --listen address other than the loopback: anyone who can connect can transmit")
    ap.add_argument("--no-ptt", action="store_true", help="refuse every PTT command (RPRT -11): never transmit")
    ap.add_argument("--idle-unkey", type=float, default=180.0, metavar="SECONDS",
                    help="unkey when the program that keyed has sent no command for this long (default 180)")
    ap.add_argument("--pin", help="the radio's PIN, for Bluetooth while its PIN lock is on (LINK-30)")
    ap.add_argument("--vfo", action="store_true",
                    help="VFO mode, as rigctld -o: \\chk_vfo says 1 and clients name the VFO (VFOA) in each command")
    ap.add_argument("-v", "--verbose", action="store_true", help="print every command and its reply")
    a = ap.parse_args(argv)
    try:
        host, lport = parse_listen(a.listen)
    except ValueError as e:
        ap.error(str(e))
    if a.idle_unkey <= 0:
        ap.error("--idle-unkey: more than 0 seconds")
    if not loopback(host) and not a.lan:
        ap.error(f"--listen {a.listen} isn't the loopback: anyone who can connect can transmit; add --lan to mean it")
    try:
        port = fl.Port(a.port)
    except (fl.PortError, OSError) as e:
        sys.exit(f"rigctld: {e}")
    except ImportError as e:
        sys.exit(f"rigctld: {e} (pip install -r tools/requirements.txt)")
    stop = threading.Event()
    rig = server = None

    def end(signum, _frame):
        raise SystemExit(128 + signum)

    for sig in (signal.SIGTERM, getattr(signal, "SIGHUP", None)):
        if sig is not None:
            signal.signal(sig, end)
    try:
        rig = Rig(fl.Link(port), no_ptt=a.no_ptt, idle_s=a.idle_unkey)
        st = rig.connect(a.pin)
        sl = st["slots"][st["active"]]
        tok = LINK_MODES.get(sl["mode"], ("?",))[0]
        rig.log(f"Toroidal {rig.version} ({rig.build}{'' if rig.official else ', unofficial'}): slot "
                f"{'ABC'[st['active']]} active, {sl['freq'] / 1e6:.5f} MHz {tok}"
                f"{', on channel ' + str(sl['channel'] + 1) if sl['flags'] & SL_ON_CHANNEL else ''}")
        if a.no_ptt or rig.build == "receive":
            rig.log("PTT: refused (" + ("--no-ptt" if a.no_ptt else "a receive-only build") + ")")
        server = Server(rig, host, lport, verbose=a.verbose, vfo_opt=a.vfo)
        rig.log(f"listening on {server.addr[0]}:{server.addr[1]}" + ("" if loopback(host) else
                                                                     " (not only this machine: --lan)"))
        threading.Thread(target=ticker, args=(rig, stop), daemon=True).start()
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        for sig in (signal.SIGINT, signal.SIGTERM, getattr(signal, "SIGHUP", None)):
            if sig is not None:
                signal.signal(sig, signal.SIG_IGN)  # the unkey below isn't cut short by a second Ctrl-C
        stop.set()
        try:
            if rig is not None:
                rig.close()
        finally:
            if server is not None:
                server.close()
            port.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())

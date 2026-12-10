#!/bin/zsh
XEON=${FERRITE_XEON:-xeon} # the box with the bladeRF (an ssh host; bladetx.sh's)
# dstargain.sh [REG48 ...]: how far the BK4829's receive audio (REG_48) can be turned down with D-STAR still decoding,
# for live D-STAR voice: the chip's audio and DAC1 share the line to the speaker amplifier, so the signal's hiss under
# the decoded voice is as loud as the chip's audio is. For each REG_48 value (hex; stock's B2BF first): the bladeRF
# sends four D-STAR transmissions (udstar's `bench gen`, 1200 Hz deviation), black's raw 16 kHz audio is recorded
# with the register held (`audio --raw --poke`, a bench build: tx-bench or bringup), and `bench check` prints the
# level at ADC1 (its codes about their mean) and what decoded. The hiss at the speaker falls by the level's ratio
# to the first line's.
#
# REG_48: bits 11:10 the first gain (0, -6, -12, -18 dB), 9:4 the second (0.5 dB a step, 3F the most), 3:0 the audio
# DAC's (about 2 dB a step, F the most), as the BK4819's data sheet has them; what each does here is what this
# measures. The defaults step the DAC's gain down, then the second gain, then the first.
#
# Before: black on a bench build, slot A (UHF, chip 1) on 446.475 narrow FM with no tone, the squelch at 0 and the
# D-STAR screen closed (its playback would pause the capture). CALL (env): the callsign sent, yours.
# Not yet run on the bench (written Dec 2026 without a radio).
set -eu
S=${BENCH_OUT:-/tmp/bench-blade}/dstar; mkdir -p $S
B=$(cd "$(dirname "$0")" && pwd)
R=$(cd $B/../.. && pwd)
P="${PY:-python3}"
L() { $P $R/tools/ferrite_link.py ${PORT:-$(ls /dev/cu.usbserial-* | head -1)} "$@"; }
G() { (cd $R && cargo run -q -p udstar --example bench -- "$@"); }
[[ -f $S/d.wav ]] || G gen $S/d.wav --seconds 2 --repeat 4 --gap 0.5 --call ${CALL:?CALL=your callsign}
[[ -f $S/d.sc16 ]] || DEV=1200 $P -I $B/fmgen.py $S/d.sc16 wav $S/d.wav >/dev/null
L term "bk rxaf 500" >/dev/null 2>&1 # the data set-up D-STAR's screen uses: the high-pass and de-emphasis off (APRS-55)
for v in ${@:-B2BF B2B8 B2B0 B150 B010 B410 B810 BC10}; do
  ($B/bladetx.sh $S/d.sc16 446.475 2>&1 | grep -i -E 'error|fail' &)
  sleep 1.5
  L audio 12 $S/$v.wav --raw 16000 --poke 48=$v > $S/$v.log 2>&1
  while pgrep -f "bladetx.sh" >/dev/null; do sleep 0.5; done
  echo "REG_48 $v: $(grep -o '[0-9]* frames lost.*clipped blocks' $S/$v.log)"
  G check $S/$v.wav | grep -v 'header from' | sed 's/^/  /'
done
L term "bk rxaf off" >/dev/null 2>&1

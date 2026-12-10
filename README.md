# Toroidal

**Toroidal is an unofficial build made from [Ferrite](https://github.com/FerriteFW/ferrite), the free firmware for the Radtel RT-950 Pro. It is not supported by the Ferrite project:** please don't take Toroidal's bugs or questions to Ferrite's issues or Discord. Ferrite's own releases are at [FerriteFW/ferrite](https://github.com/FerriteFW/ferrite); its names and logo are for those releases ([TRADEMARKS.md](TRADEMARKS.md)).

<p align="center"><b>Free firmware for the Radtel RT-950 Pro</b>, source public.</p>

> **Status: follows Ferrite 0.9.** Expect rough edges, and keep your backup.

## Start here: use Toroidal on your radio

1. **Build it** ([DEVELOPING.md](DEVELOPING.md)): `tools/mkbtf.sh tx` writes `target/ferrite-tx.ffw`, the update file.
2. **Get Ferrite Console**, the companion app, from its [Releases page](https://github.com/FerriteFW/console/releases): the macOS `.dmg`, the Linux `.AppImage` or the Windows portable `.exe`.
3. **Connect the radio** with its programming cable.
4. **Install the update file** with Console (Install › Advanced). Console backs up the whole radio first and won't go on until you've saved that file. Or over the cable: `tools/flash.py` (DEVELOPING.md).
5. **Read Ferrite's user guide** for first-run setup, the keys and every feature: Toroidal works the same way.

Going back to stock: Console's Back to stock page puts your backup and the stock firmware back.

Bugs and questions about Toroidal: [this repository's issues](https://github.com/bizkut/toroidal/issues).

## What it does

- Three slots, A, B and C: receive on two or three at once, each with its own frequency or channel.
- Transmit on the tested bands: repeater offsets, tones, a crossband repeater, a timeout warning.
- Channels and zones, scanning and a band scope.
- APRS on the radio: beacons, messages with acks, stations heard, digipeating, FX.25, KISS over Bluetooth or the cable.
- FM broadcast on any slot, HF receive (AM, SSB and CW), weather alerts (US and Canada), GPS.
- Battery: the processor slows down when nothing needs it (idle current about 19 mA, down from 64).

## Update files

A build is one update file, `.ffw`: the firmware and its data. Your own builds are unsigned: install them with Console's Install › Advanced or `tools/flash.py --dev-unsigned`. About on the radio says "Unofficial", as it should.

Ferrite's official releases are signed with Ferrite's public key (ID `5B2C47F45817851B`, in [`minisign.pub`](minisign.pub)); Toroidal builds are not.

## Safety

- At power-on the transmitter is held off before anything else runs. A fault returns the radio to that safe state.
- Factory calibration and the bootloader's update area are never written.
- Transmit limits (bands, power, timeout, battery) are checked in the firmware itself.

## For developers

Building, testing, the code's layout and how to put your own build on a radio: [DEVELOPING.md](DEVELOPING.md). The commands: `just --list`; first time: `just setup`.

## Contributing

A fix of general use belongs in Ferrite too: offer it to the Ferrite project as an issue there ([CONTRIBUTING.md](CONTRIBUTING.md)).

## Licence

[PolyForm Noncommercial 1.0.0](LICENSE.md): free for any noncommercial use. Selling it, shipping it on radios for sale or selling a service built on it needs a commercial licence. Copyright 2026 Alex Harvey.

The firmware includes others' work under their own licences (Rust crates, fonts): [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).

The names "Ferrite", "Ferrite Console" and "Ferrite Pocket" and the logo are for FerriteFW's own releases: this changed build takes the name Toroidal and leaves the logo off ([TRADEMARKS.md](TRADEMARKS.md)).

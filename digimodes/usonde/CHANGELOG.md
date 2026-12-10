# Changelog

## 0.1.0 (unreleased)

First prototype.

- `Receiver`: discriminator audio (19200 to 48000 samples/s) to `Report`s from Vaisala RS41 and Graw DFM sondes,
  both listened for at once, either polarity; 1240 B.
- RS41: header sync on its last 48 bits, the whitening mask, Reed-Solomon correction of both interleaved words in
  place, the block walk with CRCs, standard and extended frames, the newer multi-GNSS blocks (not checked against
  a real frame); serial, frame number, GPS time as UTC, position, velocity, satellites.
- DFM: Manchester half-symbols, de-interleaving, Hamming correction, GPS packets to a position a second, the
  serial number and model from the configuration channels.
- `geo`: ECEF to latitude, longitude and height in integers, within a few centimetres of `f64`.
- `ptu`: RS41 temperature, humidity and (RS41-SGP) pressure from the calibration table sent a piece a frame; DFM
  temperature; M10 temperature and humidity. Single-precision floats, once a frame.
- `m10`: M10 frame checksum and fields (both GPS variants), from bytes; no receiver.
- `encode`: RS41 frames (both layouts) and DFM frames from fields, for tests and a bench generator.
- Decodes eleven real recordings as well as the study prototype or better; readings agree with
  radiosonde_auto_rx's output on four of them.
- `examples/decode.rs`: a recording's reports, one a line.

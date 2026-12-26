# rinsynth-fm-esp32

ESP32-S3 **6-operator DX7-style FM synthesizer** firmware — the second
instrument built on the shared `rinsynth` firmware framework. Same hardware,
same plumbing, a completely different animal: full `Dx7Voice` fidelity —
32 algorithms, per-operator 4-rate/4-level EGs, key scaling, pitch EG, LFO —
played through a Dexed-style web editor, with the subtractive's full
Distortion→Chorus→Delay→Reverb FX chain on top.

The whole platform layer is inherited from the framework crates — the firmware
repo only holds the instrument: engine glue, command set, web page, OLED UI.

## Repository layout (sibling checkouts required)

This project uses **path dependencies** — the shared crates live in the
sibling `audio-tools` repo, which must be checked out next to this one:

```text
Projects/
├── audio-tools          git@github.com:Nasker/rust-audio-tools.git
│   └── crates/
│       ├── rinsynth-fw          pure framework: render loop, governor, queues,
│       │                        control state, MIDI decode, nav policies
│       ├── rinsynth-esp32-hw    ESP adapters: display, inputs, web/OTA stack,
│       │                        USB-MIDI host+device, status LED
│       ├── rinsynth-model       events, params, preset schema
│       ├── rinsynth-fm          this instrument's engine (6-op DX7 + syx codec)
│       └── rinsynth-dsp         subtractive engine + shared effects blocks
├── rinsynth-esp32       git@github.com:Nasker/rust-in-hard-synth.git
│                        reference subtractive firmware (same framework)
├── rinsynth-drum-esp32    drum machine firmware (same framework)
└── rinsynth-fm-esp32    this repo
```

Only `audio-tools` is required to build; `rinsynth-esp32`/`rinsynth-drum-esp32`
are the sibling instruments for reference/comparison.

## Build / flash

Requires the ESP-IDF Rust toolchain (`espup`, Xtensa target — see
`rust-toolchain.toml`).

```bash
cargo build --release
# dev-board pinout variant: cargo build --release --features devboard

espflash flash --port /dev/ttyACM0 target/xtensa-esp32s3-espidf/release/rinsynth-fm-esp32
# OTA image for the web updater:
espflash save-image --chip esp32s3 --flash-size 16mb \
  target/xtensa-esp32s3-espidf/release/rinsynth-fm-esp32 rinsynth-fm-esp32.bin
```

## What you get

- **Engine** — full `Dx7Voice`: 6 operators, 32 algorithms, per-op 4-rate/
  4-level EG + output level + ratio/fixed mode + coarse/fine/detune + key
  scaling (breakpoint, L/R depth & curve, rate scale, AMS, KVS); pitch EG,
  LFO (6 waves, key sync), feedback, transpose, velocity, pitch bend.
  12-voice inline pool (default cap 8) with the framework governor's
  shed-on-overload contract
- **FX** — the subtractive's full chain: Distortion (Tube/Fuzz/Crush/Fold)
  → Chorus → Delay → Reverb, each wet-gate ramped on enable
- **Boot** — a bell arpeggio announces a fresh flash (any live input cancels)
- **OLED UI** — splash → home (rotate = preset walk) → param pages
  (algo/feedback/vol/voices + per-op ratio/level) → preset browser;
  the 4 FX buttons are per-operator kill switches
- **Web UI** — Dexed-style editor on the DX7 identity: SVG algorithm
  diagram generated from the engine's own routing-flag table + 32-cell
  picker, 6 op cards with drawn envelopes, key scaling, pitch EG, LFO,
  FX controls, and a STORE box that packs the live voice into a real
  128-byte DX7 packed voice. SoftAP `rinsynth-fm` @ http://192.168.71.1,
  STA join with NVS-persisted credentials, `rinfm.local` mDNS
- **Persistence** — uploaded `.syx` dumps and web-stored voices land in a
  categorized bank (Bass…Pluck, DX7, USER) serialized to
  `/spiffs/ubank.bin` by a Core-0 worker that waits for quiet audio;
  survives reboots and OTA swaps
- **Observability** — `GET /stats` (render µs, lates, cap, heaps, drop
  counters `xerr`/`mdrp`/`cdrp`/`rtdr`, reset reason) and `GET /log`
  (last 64 log records, tee'd from UART). Render-stall watchdog reboots
  a wedged box; `NaN`/`inf` command values are rejected at the HTTP edge
- **USB-MIDI** — persisted host/device role in NVS `usb`/`role`, shared with
  the other firmware so OTA swaps keep provisioning
- **OTA** — A/B slots with health marking; upload any framework firmware
  through SETTINGS → FIRMWARE UPDATE and instruments swap over the air
- **Presets** — factory bank (E.Piano, Crystal Bell, FM Bass, Drawbar
  Organ, Growl Lead…) under `/presets`, plus whatever you store/import

## Real-time contract

Never serialize JSON on the render core — `GET /patch` and `GET /grid`
mirrors are plain-data snapshots taken on Core 1 and serialized by the
Core-0 worker (the only change that fixed the lever-drag crackle without
touching DSP cost). The save worker serializes the mirror and paces flash
writes behind quiet audio.

## Files that make it an FM synth (everything else is framework)

```text
src/control.rs     FM command ring, bank categories, ubank codec,
                   UI snapshot mailbox (render → Core-0 worker)
src/audio_task.rs  engine + BlockRenderer + Governor + boot riff,
                   snapshot publisher + SPIFFS save worker
src/webapp.rs      page bytes + /presets + /patch JSON + k= command keys
src/ui.rs          OLED screens and gestures
src/index.html     Dexed-style DX7 editor (single-file)
src/main.rs        pinout + boot wiring (+ /log tee logger)
```

`partitions.csv`, `sdkconfig.defaults`, `espflash.toml`, `build.rs`,
`rust-toolchain.toml`, `.cargo/config.toml` are copied verbatim from the
reference firmware — same OTA layout so images swap cleanly.

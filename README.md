# rinsynth-fm-esp32

ESP32-S3 **4-operator FM synthesizer** firmware — the second instrument built on
the shared `rinsynth` firmware framework. Same hardware, same plumbing, a
completely different animal: Yamaha-DX-style web identity, per-operator
ratio/level/ADSR, 8 routing algorithms, op4 self-feedback, 6-voice polyphony.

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
│       ├── rinsynth-fm          this instrument's engine (4-op FM + presets)
│       └── rinsynth-dsp         subtractive engine (other firmware)
├── rinsynth-esp32       git@github.com:Nasker/rust-in-hard-synth.git
│                        reference subtractive firmware (same framework)
└── rinsynth-fm-esp32    this repo
```

Only `audio-tools` is required to build; `rinsynth-esp32` is the sibling
instrument for reference/comparison.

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

- **Engine** — 4 operators, 8 algorithms, per-op ratio (16-step table) /
  output level / ADSR, op4 feedback, velocity, pitch bend, 6-voice inline
  pool with the framework governor's shed-on-overload contract
- **Boot** — a bell arpeggio announces a fresh flash (any live input cancels)
- **OLED UI** — splash → home (rotate = preset walk) → param pages
  (algo/feedback/vol/voices + per-op ratio/level) → preset browser;
  the 4 FX buttons are per-operator kill switches
- **Web UI** — DX7-styled panel (teal membrane buttons, LCD readout, routing
  glyphs); SoftAP `rinsynth-fm` @ http://192.168.71.1, STA join with
  NVS-persisted credentials, `rustinsynth.local` mDNS
- **USB-MIDI** — persisted host/device role in NVS `usb`/`role`, shared with
  the other firmware so OTA swaps keep provisioning
- **OTA** — A/B slots with health marking; upload any framework firmware
  through SETTINGS → FIRMWARE UPDATE and instruments swap over the air
- **Presets** — 12 factory patches (E.Piano, Crystal Bell, FM Bass, Drawbar
  Organ, Growl Lead…) under `/presets`

## Files that make it an FM synth (everything else is framework)

```text
src/control.rs     FM command ring (FmCommand on the shared Queue)
src/audio_task.rs  engine + BlockRenderer + Governor + boot riff wiring
src/webapp.rs      page bytes + /presets JSON + app k= command keys
src/ui.rs          OLED screens and gestures
src/index.html     DX7-styled web panel
src/main.rs        pinout + boot wiring
```

`partitions.csv`, `sdkconfig.defaults`, `espflash.toml`, `build.rs`,
`rust-toolchain.toml`, `.cargo/config.toml` are copied verbatim from the
reference firmware — same OTA layout so images swap cleanly.

//! ESP-IDF audio task adapter for the FM firmware — Core 1 render loop.
//!
//! Drains the shared event ring + app command ring, renders FM audio through
//! the framework BlockRenderer, keeps the governor's voice-shedding contract
//! and the OTA silence path. A short bell arpeggio plays at boot so a fresh
//! flash announces itself; any live input cancels it.

use esp_idf_hal::{
    delay::FreeRtos,
    i2s::{I2sDriver, I2sTx},
};
use log::info;
use rinsynth_esp32_hw::status;
use rinsynth_fm::{dx7_param_from_fm, dx7_ratio_index, Dx7Engine, Dx7Param, Dx7Voice};
use rinsynth_fw::audio::{
    governor::{Decision, Governor},
    render::BlockRenderer,
    BLOCKS_PER_SEC, BLOCK_US, SAMPLE_RATE,
};
use rinsynth_fw::control;
use rinsynth_fm_esp32::control as fm;
use rinsynth_fm_esp32::control::FmCommand;
use rinsynth_model::event::SynthEvent;

struct AudioTaskArgs {
    tx: I2sDriver<'static, I2sTx>,
    bank: Vec<Dx7Voice>,
}

/// Transfer driver ownership to a pinned FreeRTOS task before Wi-Fi startup.
pub fn start(tx: I2sDriver<'static, I2sTx>, bank: Vec<Dx7Voice>) {
    let ctx = Box::new(AudioTaskArgs { tx, bank });
    unsafe {
        esp_idf_hal::task::create(
            audio_task_trampoline,
            c"rinsynth-fm-audio",
            // Dx7Engine is ~9 KB inline (12 voices × 6 ops) — headroom
            // matters: a stack overflow after mark_boot_valid() leaves
            // the OTA image permanently "valid" → unrecoverable boot
            // loop over the air.
            40 * 1024,
            Box::into_raw(ctx).cast(),
            10,
            Some(esp_idf_hal::cpu::Core::Core1),
        )
        .expect("create audio task");
    }
}

extern "C" fn audio_task_trampoline(arg: *mut core::ffi::c_void) {
    let args = unsafe { Box::from_raw(arg as *mut AudioTaskArgs) };
    if std::panic::catch_unwind(move || run(args.tx, args.bank)).is_err() {
        log::error!("fm audio task panicked — restarting system");
        unsafe { esp_idf_sys::esp_restart() }
    }
    unsafe { esp_idf_sys::vTaskDelete(core::ptr::null_mut()) }
}

/// Boot announcement: a rising FM-bell arpeggio, then it lets go.
/// (block, note, on) — 128-frame blocks ≈ 2.9 ms each.
const RIFF: &[(u32, u8, bool)] = &[
    (0, 72, true),
    (4, 72, false),
    (104, 76, true),
    (108, 76, false),
    (208, 79, true),
    (212, 79, false),
    (312, 84, true),
    (316, 84, false),
];

/// 10-byte DX7 name → trimmed display string (non-ASCII → '?').
fn dx7_name(v: &Dx7Voice) -> String {
    let end = v.name.iter().position(|&b| b == 0).unwrap_or(10);
    v.name[..end]
        .iter()
        .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' })
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Engine patch + live FX/cap → exactly the 18 rows the OLED displays.
/// Display "OP n" reads DX7 internal op 6-n, matching `ui.rs`.
fn patch_rows(engine: &Dx7Engine, cap: usize) -> [f32; 18] {
    let p = &engine.patch;
    let mut rows = [0.0f32; 18];
    rows[0] = p
        .legacy_alg
        .filter(|_| p.custom_flags.is_some())
        .unwrap_or(p.algorithm) as f32;
    rows[1] = p.feedback as f32 / 7.0;
    rows[2] = p.master_volume;
    rows[3] = cap as f32;
    rows[4] = engine.chorus_on() as u8 as f32;
    rows[5] = engine.delay_on() as u8 as f32;
    for n in 1..=6usize {
        let o = &p.ops[6 - n];
        rows[6 + (n - 1) * 2] = dx7_ratio_index(o) as f32;
        rows[7 + (n - 1) * 2] = o.out_level as f32 / 99.0;
    }
    rows
}

fn publish_ui_state(engine: &Dx7Engine, cap: usize) {
    // `legacy_alg` is only a routing override while `custom_flags` is active;
    // a DX7 ALG edit clears the flags and must also retire the legacy label.
    let legacy = engine
        .patch
        .legacy_alg
        .filter(|_| engine.patch.custom_flags.is_some());
    fm::publish_ui_rows(&patch_rows(engine, cap), legacy);
    // Keep the web-side preset-detail entry in sync with the *live* patch.
    // Only a snapshot is queued here — the ~1.5 KB JSON serialization
    // (dtoa) runs on the Core-0 worker; doing it inline on the render core
    // once per cmd was the slider-drag crackle.
    fm::queue_ui_snapshot(
        control::current_preset_index(),
        engine.patch.clone(),
        crate::webapp::fx_snapshot(engine),
    );
}

fn run(mut tx: I2sDriver<'static, I2sTx>, mut bank: Vec<Dx7Voice>) {
    // First boot on a fresh chip formats the SPIFFS partition inside the
    // mount call — ~30 s of bus-suspending erases. Hold silence until it
    // returns; the timeout means a broken mount can never mute the box.
    rinsynth_esp32_hw::web::wait_storage_ready(std::time::Duration::from_secs(60));
    // Persisted user bank: uploaded .syx voices and web-stored patches
    // live in /spiffs/ubank.bin and survive reboots. Factory voices are
    // compiled in — the file only carries the bank's "extra" tail.
    let factory_len = bank.len();
    match std::fs::read(fm::UBANK_PATH) {
        Ok(d) => match fm::decode_user_bank(&d) {
            Some(voices) => {
                info!("fm: restored {} persisted voice(s) from ubank", voices.len());
                bank.extend(voices);
            }
            None => log::warn!("fm: {} exists but won't decode — factory bank only", fm::UBANK_PATH),
        },
        Err(_) => info!("fm: no persisted user bank"),
    }
    fm::set_ui_extra_bank(&bank[factory_len..]);
    // Core-0 writer for the user bank — flash writes suspend XIP, so a
    // dedicated task paces them behind quiet audio (same contract as the
    // drum firmware's save worker). The worker also serializes the /patch
    // mirror (by-value voice snapshot + nested format! chains) — it needs
    // real stack, same 12 KB the drum worker gets.
    std::thread::Builder::new()
        .name("fm-save".into())
        .stack_size(12 * 1024)
        .spawn(save_worker)
        .expect("fm save worker");
    let mut events = control::event_receiver().expect("event receiver");
    let mut commands = fm::command_receiver().expect("command receiver");
    tx.tx_enable().expect("tx_enable");
    info!("fm: I2S TX running @ {} Hz stereo 16-bit", SAMPLE_RATE);

    let mut engine = Dx7Engine::new(12, SAMPLE_RATE);
    let mut renderer = BlockRenderer::default();
    let mut governor = Governor::new(12);
    // Boot user ceiling: 12-voice pool, default cap 8 (web/OLED may raise it).
    control::set_user_voice_cap(8);
    let mut peak = 0.0f32;
    let mut blocks = 0u32;
    let mut riff_idx = 0usize;
    let mut mon_next = BLOCKS_PER_SEC * 11;
    let mut worst_us = 0i64;
    let mut sum_us = 0i64;
    let mut n_us = 0i64;
    let mut lates = 0u32;

    // 1 s settle, then the bell riff on preset 1 (Crystal Bell).
    for _ in 0..BLOCKS_PER_SEC {
        tx.write(renderer.bytes(), 1000).ok();
    }
    let boot_idx = if bank.len() > 1 { 1 } else { 0 };
    let riff_preset = &bank[boot_idx];
    info!("fm: applying boot preset '{}'", dx7_name(riff_preset));
    engine.apply_voice(riff_preset);
    control::set_current_preset_index(boot_idx);
    engine.set_voice_cap(governor.cap());
    publish_ui_state(&engine, governor.cap().min(control::user_voice_cap()));
    info!("fm: boot riff start");

    loop {
        // Loop-stage markers for the liveness watchdog's stall report.
        control::set_loop_stage(1);
        while let Some(ev) = events.pop() {
            if matches!(ev.kind, rinsynth_model::event::SynthEventKind::NoteOn) {
                status::notify(status::Event::MidiActivity);
            }
            engine.receive_event(ev);
        }
        while let Some(cmd) = commands.pop() {
            match cmd {
                FmCommand::Nop => {}
                FmCommand::Param(p, v) => {
                    // The governor's ceiling must follow the user's Voices
                    // control, or it clamps back to the boot default. The
                    // engine's cap comes solely from the governor (applied
                    // via the cap-change check below), so VoiceCap is NOT
                    // forwarded to the engine — bypassing the governor let
                    // the engine run at 8 voices while the governor sat at 6.
                    if matches!(p, rinsynth_fm::FmParam::VoiceCap) {
                        control::set_user_voice_cap(v as u8);
                    } else if let Some(dp) = dx7_param_from_fm(p, v) {
                        // Wire Feedback is 0..1; Dx7Param::Feedback takes
                        // DX7 units 0..7 — scaled here (the ONE place, see
                        // dx7_param_from_fm's doc).
                        let v = if matches!(dp, Dx7Param::Feedback) { v * 7.0 } else { v };
                        engine.set_param(dp, v);
                    }
                    publish_ui_state(&engine, governor.cap().min(control::user_voice_cap()));
                }
            }
        }
        if let Some(prog) = control::take_program_change() {
            if let Some(p) = bank.get(prog as usize) {
                engine.apply_voice(p);
                control::set_current_preset_index(prog as usize);
                publish_ui_state(&engine, governor.cap().min(control::user_voice_cap()));
                info!("fm: preset [{}] '{}' ({})", prog, dx7_name(p), p.category);
            }
        }
        // .syx bulk-dump upload: append voices, rebuild the web catalog,
        // persist the whole extra bank (persisted + appended) to SPIFFS.
        if let Some(new_voices) = fm::take_uploaded_bank() {
            let n = new_voices.len();
            bank.extend(new_voices);
            fm::set_ui_extra_bank(&bank[factory_len..]);
            crate::webapp::refresh_presets(&bank);
            fm::queue_bank_save(fm::encode_user_bank(&bank[factory_len..]));
            publish_ui_state(&engine, governor.cap().min(control::user_voice_cap()));
            info!("fm: syx upload appended {} voices (bank now {}), persisting user bank", n, bank.len());
        }
        if let Some(clock_bpm) = control::take_clock_bpm() {
            engine.set_bpm(clock_bpm);
            control::set_current_bpm(engine.bpm());
        }

        // Boot riff — live input cancels it outright.
        if riff_idx < RIFF.len() {
            if control::midi_seen() {
                riff_idx = RIFF.len();
            } else if blocks >= RIFF[riff_idx].0 {
                let (_, note, on) = RIFF[riff_idx];
                engine.receive_event(if on {
                    SynthEvent::note_on_midi(note, 110)
                } else {
                    SynthEvent::note_off(note)
                });
                riff_idx += 1;
                if riff_idx == RIFF.len() {
                    info!("fm: boot riff done");
                    control::set_riff_done(true);
                }
            }
        }

        // OTA modal silence: flash erase stalls XIP on both cores.
        control::set_loop_stage(5);
        let dt = if rinsynth_esp32_hw::ota::is_active() {
            renderer.pcm.fill(0);
            0
        } else {
            let t0 = unsafe { esp_idf_sys::esp_timer_get_time() };
            renderer.generate(&mut || engine.next_sample_stereo(), false, &mut peak);
            let t1 = unsafe { esp_idf_sys::esp_timer_get_time() };
            t1 - t0
        };
        if dt > worst_us {
            worst_us = dt;
        }
        sum_us += dt;
        n_us += 1;
        if dt > BLOCK_US as i64 {
            lates += 1;
        }
        control::set_active_voices(engine.active_voice_count());

        let old_cap = governor.cap();
        let decision = governor.observe(blocks, dt, control::user_voice_cap());
        if governor.cap() != old_cap {
            engine.set_voice_cap(governor.cap());
            publish_ui_state(&engine, governor.cap());
        }
        match decision {
            Decision::Shed => {
                if engine.active_voice_count() > governor.cap() {
                    if let Some(note) = engine.shed_voice() {
                        info!("cpu-guard: sustained lates -> cap {} (shed {})", governor.cap(), note);
                    }
                }
                status::notify(status::Event::Overload);
            }
            Decision::Restored { worst_us } => {
                info!("cpu-guard: margin ok (worst {}us) -> cap {}", worst_us, governor.cap());
            }
            Decision::Unchanged => {}
        }
        if matches!(decision, Decision::Shed) && governor.cap() == old_cap {
            // A shed at the floor still refreshes the OLED mirror even though
            // the VOI row's numeric cap did not move.
            publish_ui_state(&engine, governor.cap());
        }

        control::set_loop_stage(6);
        if tx.write(renderer.bytes(), 1000).is_err() {
            control::note_tx_err();
            status::notify(status::Event::Overload);
        }
        blocks = blocks.wrapping_add(1);
        // Heartbeat for /stats `blk` and the shared liveness watchdog.
        control::set_render_blocks(blocks);

        // Lightweight monitor line (~every 11 s): heap + render headroom.
        if blocks >= mon_next {
            // Publish the window for the /stats endpoint before resetting.
            control::set_render_stats(
                if n_us > 0 { (sum_us / n_us) as u32 } else { 0 },
                worst_us as u32,
                lates,
                governor.cap() as u32,
            );
            info!(
                "mon: heap={} avg={}us worst={}us/{}us lates={} voices={} cap={} peak={:.2}",
                unsafe { esp_idf_sys::esp_get_free_heap_size() },
                if n_us > 0 { sum_us / n_us } else { 0 },
                worst_us,
                BLOCK_US,
                lates,
                engine.active_voice_count(),
                governor.cap(),
                peak
            );
            worst_us = 0;
            sum_us = 0;
            n_us = 0;
            lates = 0;
            peak = 0.0;
            mon_next = blocks + BLOCKS_PER_SEC * 11;
        }
        control::set_loop_stage(0);
        FreeRtos::delay_ms(0);
    }
}

/// Core-0 bank writer: flash writes suspend the XIP/PSRAM bus, so the
/// user bank is written only when audio is quiet (no voices, no events
/// for ~1.5 s) — same contract as the drum firmware's save worker.
/// A 45 s cap guarantees persistence even during continuous play.
fn save_worker() {
    loop {
        // Cheap job first: serialize the latest /patch mirror JSON. The
        // mailbox coalesces drags to the newest snapshot, so at most one
        // build per worker tick (100 ms) regardless of command rate.
        if let Some((idx, patch, fx)) = fm::take_ui_snapshot() {
            rinsynth_esp32_hw::web::set_preset_detail(
                idx,
                crate::webapp::preset_to_ui_json(&patch, Some(&fx)),
            );
            continue;
        }
        let Some(blob) = fm::take_bank_save() else {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        };
        let mut quiet_ms = 0u32;
        let mut waited_ms = 0u32;
        let mut last_ev = control::event_count();
        while waited_ms < 45000
            && (quiet_ms < 1500
                || control::active_voices() > 0
                || rinsynth_esp32_hw::ota::is_active())
        {
            std::thread::sleep(std::time::Duration::from_millis(100));
            waited_ms += 100;
            let ev = control::event_count();
            if ev == last_ev && control::active_voices() == 0 {
                quiet_ms += 100;
            } else {
                quiet_ms = 0;
            }
            last_ev = ev;
        }
        let tmp = format!("{}.tmp", fm::UBANK_PATH);
        if let Err(e) = std::fs::write(&tmp, &blob) {
            log::error!("fm: ubank write failed: {}", e);
            continue;
        }
        if let Err(e) = std::fs::rename(&tmp, fm::UBANK_PATH) {
            log::error!("fm: ubank rename failed: {}", e);
            continue;
        }
        info!("fm: user bank persisted ({} bytes)", blob.len());
    }
}

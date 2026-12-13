//! ESP-IDF audio task adapter for the FM firmware — Core 1 render loop.
//!
//! Skeleton: drains the shared event/command rings, renders silence through
//! the framework BlockRenderer, and honors the OTA silence contract. The FM
//! engine replaces `next_sample_stereo` when it lands.

use esp_idf_hal::{
    delay::FreeRtos,
    i2s::{I2sDriver, I2sTx},
};
use log::info;
use rinsynth_esp32_hw::status;
use rinsynth_fw::audio::render::BlockRenderer;
use rinsynth_fw::control;
use rinsynth_fm_esp32::control as fm;
use rinsynth_model::types::StereoSample;

struct AudioTaskArgs {
    tx: I2sDriver<'static, I2sTx>,
}

/// Transfer driver ownership to a pinned FreeRTOS task before Wi-Fi startup.
pub fn start(tx: I2sDriver<'static, I2sTx>) {
    let ctx = Box::new(AudioTaskArgs { tx });
    unsafe {
        esp_idf_hal::task::create(
            audio_task_trampoline,
            c"rinsynth-fm-audio",
            24 * 1024,
            Box::into_raw(ctx).cast(),
            10,
            Some(esp_idf_hal::cpu::Core::Core1),
        )
        .expect("create audio task");
    }
}

extern "C" fn audio_task_trampoline(arg: *mut core::ffi::c_void) {
    let args = unsafe { Box::from_raw(arg as *mut AudioTaskArgs) };
    if std::panic::catch_unwind(move || run(args.tx)).is_err() {
        log::error!("fm audio task panicked — restarting system");
        unsafe { esp_idf_sys::esp_restart() }
    }
    unsafe { esp_idf_sys::vTaskDelete(core::ptr::null_mut()) }
}

fn run(mut tx: I2sDriver<'static, I2sTx>) {
    info!("fm: I2S TX running @ 44100 Hz stereo 16-bit");
    let mut events = control::event_receiver().expect("event receiver");
    let mut commands = fm::command_receiver().expect("command receiver");
    let mut renderer = BlockRenderer::default();
    let mut peak = 0.0f32;

    loop {
        // Command/event drain stays even while rendering silence so the
        // OTA mute path and queue pressure semantics match every firmware.
        while let Some(_cmd) = commands.pop() {}
        while let Some(_ev) = events.pop() {}

        // OTA modal silence: flash erase stalls XIP on both cores, so the
        // render loop emits zeros for the whole upload.
        if rinsynth_esp32_hw::ota::is_active() {
            renderer.pcm.fill(0);
        } else {
            // Stub engine: silence. FM engine plugs in as
            // `&mut || engine.next_sample_stereo()` here.
            renderer.generate(&mut || StereoSample::ZERO, false, &mut peak);
        }

        if tx.write(renderer.bytes(), 1000).is_err() {
            status::notify(status::Event::Overload);
        }
        FreeRtos::delay_ms(1);
    }
}

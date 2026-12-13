//! ESP32-S3 FM firmware composition root — same hardware, same plumbing,
//! different brain. Skeleton: silence render + full shared stack.

use esp_idf_hal::i2s::config::{
    Config, DataBitWidth, SlotMode, StdClkConfig, StdConfig, StdGpioConfig, StdSlotConfig,
};
use esp_idf_hal::i2s::I2sDriver;
use esp_idf_hal::peripherals::Peripherals;
use log::info;
use rinsynth_esp32_hw::{ota, status, usb_device_midi, usb_midi, usb_role_store, web};
use rinsynth_fw::{audio::SAMPLE_RATE, usb_role::UsbRole};
use rinsynth_model::presets::Preset;

mod audio_task;
mod webapp;

fn main() -> anyhow::Result<()> {
    esp_idf_sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    info!("rinsynth-fm-esp32 {} — fm engine render", env!("CARGO_PKG_VERSION"));

    let bank: Vec<Preset> = Vec::new(); // FM preset schema lands with the engine
    let p = Peripherals::take()?;

    status::init(p.pins.gpio48);

    // Pinout identical to the reference firmware — same hardware.
    // devboard: OLED 41/40/42/2/1 | FX btns 8/18/17/16 | enc 15/47/9 |
    // I2S BCK=21 DIN=0 MCLK=39 WS=45 | pots 4/5/6/7 | MIDI RX=14.
    let std_cfg = StdConfig::new(
        Config::default(),
        StdClkConfig::from_sample_rate_hz(SAMPLE_RATE),
        StdSlotConfig::philips_slot_default(DataBitWidth::Bits16, SlotMode::Stereo),
        StdGpioConfig::default(),
    );
    let modem = p.modem;
    #[cfg(feature = "devboard")]
    let tx = I2sDriver::new_std_tx(
        p.i2s0,
        &std_cfg,
        p.pins.gpio21,
        p.pins.gpio0,
        Some(p.pins.gpio39),
        p.pins.gpio45,
    )?;
    #[cfg(not(feature = "devboard"))]
    let tx = I2sDriver::new_std_tx(
        p.i2s0,
        &std_cfg,
        p.pins.gpio6,
        p.pins.gpio5,
        Some(p.pins.gpio7),
        p.pins.gpio4,
    )?;

    webapp::init(&bank);
    audio_task::start(tx);

    if let Err(e) = web::start(modem) {
        log::error!("web: failed to start SoftAP/HTTP server: {:?}", e);
        status::set(status::Status::Error);
    } else {
        status::set(status::Status::Ready);
    }

    match usb_role_store::load_for_boot() {
        UsbRole::Host => usb_midi::start(),
        UsbRole::Device => usb_device_midi::start(),
    }

    // OTA health gate: task running + web up = good image.
    ota::mark_boot_valid();

    loop {
        esp_idf_hal::delay::FreeRtos::delay_ms(60_000);
    }
}

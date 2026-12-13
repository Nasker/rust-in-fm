//! FM firmware surface for the shared `rinsynth_esp32_hw::web` stack.

use rinsynth_esp32_hw::web::{self, WebApp};
use rinsynth_fm_esp32::control::{push_cmd, FmCommand};
use rinsynth_model::presets::Preset;
use rinsynth_esp32_hw::web::query_param;

const INDEX_HTML: &str = include_str!("index.html");

static WEBAPP: WebApp = WebApp {
    ap_ssid: "rinsynth-fm",
    index_html: INDEX_HTML,
    handle_cmd: cmd,
};

/// Boot-time registration: page + command table + preset JSON (empty bank
/// until the FM preset schema exists).
pub fn init(_bank: &[Preset]) {
    web::init_app(&WEBAPP);
    web::init_presets_json("[]".to_string(), Vec::new());
}

/// App-owned `k=` keys. Stub: forward everything to FmCommand::Param once the
/// engine param table exists.
fn cmd(seg: &str) -> bool {
    let key = query_param(seg, "k").unwrap_or("");
    let Some(v) = query_param(seg, "v").and_then(|v| v.parse::<f32>().ok()) else {
        return true;
    };
    match key {
        "bpm" => push_cmd(FmCommand::Bpm(v)),
        "pcap" => push_cmd(FmCommand::VoiceCap(v as u8)),
        _ => {}
    }
    true
}

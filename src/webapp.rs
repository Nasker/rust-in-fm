//! FM firmware surface for the shared `rinsynth_esp32_hw::web` stack:
//! page bytes, preset JSON, and the app-owned `k=` command keys.
//!
//! Shared keys (`on`/`off`/`usb`/`wstop`/`wpow`/`dl`) are handled by the
//! hardware crate before anything reaches `cmd` here.

use rinsynth_esp32_hw::web::{self, query_param, WebApp};
use rinsynth_fm::{FmParam, FmPreset};
use rinsynth_fm_esp32::control::{self, push_cmd, FmCommand};

const INDEX_HTML: &str = include_str!("index.html");

static WEBAPP: WebApp = WebApp {
    ap_ssid: "rinsynth-fm",
    index_html: INDEX_HTML,
    handle_cmd: cmd,
};

/// Boot-time registration: page + command table + preset catalog JSON
/// (directory + per-preset UI details).
pub fn init(bank: &[FmPreset]) {
    web::init_app(&WEBAPP);
    let mut list_json = String::with_capacity(1024);
    list_json.push('[');
    let mut details = Vec::with_capacity(bank.len());
    for (i, p) in bank.iter().enumerate() {
        if i > 0 {
            list_json.push(',');
        }
        list_json.push_str(&format!(
            "{{\"i\":{},\"n\":\"{}\",\"c\":\"{}\"}}",
            i, p.name, p.category
        ));
        details.push(preset_to_ui_json(p));
    }
    list_json.push(']');
    web::init_presets_json(list_json, details);
}

/// App-owned command keys: one `;`-separated segment, already stripped of
/// the shared builtins. Unknown keys are ignored.
fn cmd(seg: &str) -> bool {
    let key = query_param(seg, "k").unwrap_or("");
    let Some(v) = query_param(seg, "v").and_then(|v| v.parse::<f32>().ok()) else {
        return true;
    };
    let op = |n: u8| -> Option<u8> { Some(n - 1) };
    match key {
        "algo" => push_cmd(FmCommand::Param(FmParam::Algorithm, v)),
        "fb" => push_cmd(FmCommand::Param(FmParam::Feedback, v)),
        "vol" => push_cmd(FmCommand::Param(FmParam::MasterVolume, v)),
        "pcap" => push_cmd(FmCommand::Param(FmParam::VoiceCap, v)),
        "bpm" => push_cmd(FmCommand::Param(FmParam::Bpm, v)),
        "cho_e" => push_cmd(FmCommand::Param(FmParam::ChorusOn, v)),
        "cho_r" => push_cmd(FmCommand::Param(FmParam::ChorusRate, v)),
        "cho_d" => push_cmd(FmCommand::Param(FmParam::ChorusDepth, v)),
        "cho_m" => push_cmd(FmCommand::Param(FmParam::ChorusMix, v)),
        "dly_e" => push_cmd(FmCommand::Param(FmParam::DelayOn, v)),
        "dly_t" => push_cmd(FmCommand::Param(FmParam::DelayTime, v)),
        "dly_f" => push_cmd(FmCommand::Param(FmParam::DelayFeedback, v)),
        "dly_m" => push_cmd(FmCommand::Param(FmParam::DelayMix, v)),
        // Per-op keys: r/l/a/d/s/e + op number (1..4).
        _ if key.len() == 2 => {
            let i = match key.as_bytes()[1] {
                b @ b'1'..=b'4' => b - b'0',
                _ => return true,
            };
            let Some(op) = op(i) else { return true };
            let param = match key.as_bytes()[0] {
                b'r' => FmParam::OpRatio(op),
                b'l' => FmParam::OpLevel(op),
                b'a' => FmParam::OpAttack(op),
                b'd' => FmParam::OpDecay(op),
                b's' => FmParam::OpSustain(op),
                b'e' => FmParam::OpRelease(op),
                _ => return true,
            };
            push_cmd(FmCommand::Param(param, v));
        }
        _ => {}
    }
    let _ = control::dropped_commands();
    true
}

/// Preset → the key set `applyPresetObj` in index.html understands.
fn preset_to_ui_json(p: &FmPreset) -> String {
    format!(
        concat!(
            "{{\"algo\":{},\"fb\":{:.3},",
            "\"r1\":{},\"r2\":{},\"r3\":{},\"r4\":{},",
            "\"l1\":{:.3},\"l2\":{:.3},\"l3\":{:.3},\"l4\":{:.3},",
            "\"a1\":{:.3},\"a2\":{:.3},\"a3\":{:.3},\"a4\":{:.3},",
            "\"d1\":{:.3},\"d2\":{:.3},\"d3\":{:.3},\"d4\":{:.3},",
            "\"s1\":{:.3},\"s2\":{:.3},\"s3\":{:.3},\"s4\":{:.3},",
            "\"e1\":{:.3},\"e2\":{:.3},\"e3\":{:.3},\"e4\":{:.3},",
            "\"vol\":{:.3}}}"
        ),
        p.algorithm,
        p.feedback,
        p.ops[0].ratio,
        p.ops[1].ratio,
        p.ops[2].ratio,
        p.ops[3].ratio,
        p.ops[0].level,
        p.ops[1].level,
        p.ops[2].level,
        p.ops[3].level,
        p.ops[0].attack,
        p.ops[1].attack,
        p.ops[2].attack,
        p.ops[3].attack,
        p.ops[0].decay,
        p.ops[1].decay,
        p.ops[2].decay,
        p.ops[3].decay,
        p.ops[0].sustain,
        p.ops[1].sustain,
        p.ops[2].sustain,
        p.ops[3].sustain,
        p.ops[0].release,
        p.ops[1].release,
        p.ops[2].release,
        p.ops[3].release,
        p.master_volume,
    )
}

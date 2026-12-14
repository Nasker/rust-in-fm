//! FM firmware surface for the shared `rinsynth_esp32_hw::web` stack:
//! page bytes, preset JSON, the app-owned `k=` command keys, and the
//! `POST /syx` DX7 bulk-dump upload.
//!
//! Shared keys (`on`/`off`/`usb`/`wstop`/`wpow`/`dl`) are handled by the
//! hardware crate before anything reaches `cmd` here.

use rinsynth_esp32_hw::web::{self, query_param, WebApp};
use rinsynth_fm::{parse_syx, Dx7Voice, FmParam};
use rinsynth_fm_esp32::control::{self, push_cmd, FmCommand};

const INDEX_HTML: &str = include_str!("index.html");

static WEBAPP: WebApp = WebApp {
    ap_ssid: "rinsynth-fm",
    index_html: INDEX_HTML,
    handle_cmd: cmd,
    syx_handler: Some(syx_upload),
};

/// Boot-time registration: page + command table + preset catalog JSON
/// (directory + per-preset UI details).
pub fn init(bank: &[Dx7Voice]) {
    web::init_app(&WEBAPP);
    write_presets_json(bank);
}

/// Re-publish the preset catalog after the bank grew (`.syx` upload).
/// The audio task owns the bank and calls this once it has appended the
/// new voices.
pub fn refresh_presets(bank: &[Dx7Voice]) {
    write_presets_json(bank);
}

fn write_presets_json(bank: &[Dx7Voice]) {
    let mut list_json = String::with_capacity(1024);
    list_json.push('[');
    let mut details = Vec::with_capacity(bank.len());
    for (i, p) in bank.iter().enumerate() {
        if i > 0 {
            list_json.push(',');
        }
        list_json.push_str(&format!(
            "{{\"i\":{},\"n\":\"{}\",\"c\":\"{}\"}}",
            i,
            json_name(p),
            p.category
        ));
        details.push(preset_to_ui_json(p));
    }
    list_json.push(']');
    web::init_presets_json(list_json, details);
}

/// 10-byte DX7 name → JSON-safe trimmed string (printable ASCII only).
fn dx7_name(v: &Dx7Voice) -> String {
    let end = v.name.iter().position(|&b| b == 0).unwrap_or(10);
    v.name[..end]
        .iter()
        .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' })
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn json_name(v: &Dx7Voice) -> String {
    dx7_name(v).replace('\\', " ").replace('"', "'")
}

/// DX7 coarse+fine → the legacy UI's RATIOS-table index (nearest entry).
/// coarse 0 → 0.5; otherwise coarse × (1 + fine/100).
fn ratio_index(op: &rinsynth_fm::Dx7Op) -> u8 {
    let ratio = if op.coarse == 0 {
        0.5
    } else {
        op.coarse as f32 * (1.0 + 0.01 * op.fine as f32)
    };
    let mut best = 0u8;
    let mut best_err = f32::MAX;
    for (i, r) in rinsynth_fm::engine::RATIOS.iter().enumerate() {
        let d = (r - ratio).abs();
        if d < best_err {
            best_err = d;
            best = i as u8;
        }
    }
    best
}

/// App-owned command keys: one `;`-separated segment, already stripped of
/// the shared builtins. Unknown keys are ignored.
fn cmd(seg: &str) -> bool {
    let key = query_param(seg, "k").unwrap_or("");
    let Some(v) = query_param(seg, "v").and_then(|v| v.parse::<f32>().ok()) else {
        return true;
    };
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
        // Per-op keys: r/l/a/d/s/e + op number (1..6). Web "OP n" sends
        // index n-1; dx7_param_from_fm maps it to DX7 internal 6-n.
        _ if key.len() == 2 => {
            let i = match key.as_bytes()[1] {
                b @ b'1'..=b'6' => b - b'1',
                _ => return true,
            };
            let param = match key.as_bytes()[0] {
                b'r' => FmParam::OpRatio(i),
                b'l' => FmParam::OpLevel(i),
                b'a' => FmParam::OpAttack(i),
                b'd' => FmParam::OpDecay(i),
                b's' => FmParam::OpSustain(i),
                b'e' => FmParam::OpRelease(i),
                _ => return true,
            };
            push_cmd(FmCommand::Param(param, v));
        }
        _ => {}
    }
    let _ = control::dropped_commands();
    true
}

/// `POST /syx` body handler — parse a DX7 bulk dump (or single raw voice)
/// and park the voices for the audio task, which owns the live bank.
/// Returns (HTTP status, JSON body).
fn syx_upload(bytes: &[u8]) -> (u16, String) {
    match parse_syx(bytes) {
        Ok(voices) => {
            let n = voices.len();
            let names = voices
                .iter()
                .map(json_name)
                .collect::<Vec<_>>()
                .join("\",\"");
            control::set_uploaded_bank(voices);
            (
                200,
                format!("{{\"ok\":true,\"n\":{},\"names\":[\"{}\"]}}", n, names),
            )
        }
        Err(e) => (
            400,
            format!("{{\"ok\":false,\"err\":\"{:?}\"}}", e),
        ),
    }
}

/// Preset → the key set `applyPresetObj` in index.html understands.
/// Web "OP n" reads DX7 internal op 6-n. For legacy-converted voices
/// (`legacy_alg`/`custom_flags`) `algo` is the original 4-op algorithm
/// index and `cust` flags it so the page shows the legacy routing name.
fn preset_to_ui_json(p: &Dx7Voice) -> String {
    // ops[5-n] = DX7 OP n (web op numbering).
    let ops: Vec<&rinsynth_fm::Dx7Op> = (0..6).map(|n| &p.ops[5 - n]).collect();
    let mut s = String::with_capacity(320);
    s.push_str(&format!(
        "{{\"algo\":{},\"cust\":{},\"fb\":{:.3},",
        p.legacy_alg.unwrap_or(p.algorithm),
        p.legacy_alg.is_some(),
        p.feedback as f32 / 7.0
    ));
    for (i, o) in ops.iter().enumerate() {
        s.push_str(&format!(
            "\"r{}\":{},\"l{}\":{:.3},\"a{}\":{:.3},\"d{}\":{:.3},\"s{}\":{:.3},\"e{}\":{:.3},",
            i + 1,
            ratio_index(o),
            i + 1,
            o.out_level as f32 / 99.0,
            i + 1,
            o.rates[0] as f32 / 99.0,
            i + 1,
            o.rates[1] as f32 / 99.0,
            i + 1,
            o.levels[1] as f32 / 99.0,
            i + 1,
            o.rates[3] as f32 / 99.0,
        ));
    }
    s.push_str(&format!("\"vol\":{:.3}}}", p.master_volume));
    s
}

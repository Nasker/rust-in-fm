//! FM firmware surface for the shared `rinsynth_esp32_hw::web` stack:
//! page bytes, preset JSON, the app-owned `k=` command keys, and the
//! `POST /syx` DX7 bulk-dump upload.
//!
//! Shared keys (`on`/`off`/`usb`/`wstop`/`wpow`/`dl`) are handled by the
//! hardware crate before anything reaches `cmd` here.

use rinsynth_esp32_hw::web::{self, query_param, query_param_f32, WebApp};
use rinsynth_fm::{dx7_ratio_index, parse_syx, Dx7Engine, Dx7Voice, FmParam};
use rinsynth_fm_esp32::control::{self, push_cmd, FmCommand, FxSnapshot};

const INDEX_HTML: &str = include_str!("index.html");

static WEBAPP: WebApp = WebApp {
    ap_ssid: "rinsynth-fm",
    hostname: Some("rinfm"),
    usb_name: Some("RUST IN FM"),
    index_html: INDEX_HTML,
    handle_cmd: cmd,
    syx_handler: Some(syx_upload),
    sample_handler: None,
    grid_handler: None,
    preset_handler: None,
    logo_svg: Some(include_bytes!("logo.svg")),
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
        details.push(preset_to_ui_json(p, None));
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

/// App-owned command keys: one `;`-separated segment, already stripped of
/// the shared builtins. Unknown keys are ignored.
fn cmd(seg: &str) -> bool {
    let key = query_param(seg, "k").unwrap_or("");
    // Finite-checked: "NaN"/"inf" parse as f32 but would poison DSP params.
    let Some(v) = query_param_f32(seg, "v") else {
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
        // Distortion + reverb — same dt_*/rv_* keys as the subtractive UI.
        "dt_e" => push_cmd(FmCommand::Param(FmParam::DistOn, v)),
        "dt_t" => push_cmd(FmCommand::Param(FmParam::DistType, v)),
        "dt_d" => push_cmd(FmCommand::Param(FmParam::DistDrive, v)),
        "dt_m" => push_cmd(FmCommand::Param(FmParam::DistMix, v)),
        "rv_e" => push_cmd(FmCommand::Param(FmParam::ReverbOn, v)),
        "rv_r" => push_cmd(FmCommand::Param(FmParam::ReverbRoom, v)),
        "rv_d" => push_cmd(FmCommand::Param(FmParam::ReverbDamp, v)),
        "rv_m" => push_cmd(FmCommand::Param(FmParam::ReverbMix, v)),
        // Full-fidelity op editor: k=op&o=<1..6>&f=<field>&v=<raw DX7>.
        // Web "OP n" sends index n-1; dx7_param_from_fm maps it to DX7
        // internal 6-n. Env fields pack web_op*4+seg.
        "op" => {
            let i = match query_param(seg, "o").and_then(|s| s.parse::<u8>().ok()) {
                Some(o @ 1..=6) => o - 1,
                _ => return true,
            };
            let seg4 = |s: u8| i * 4 + s;
            let param = match query_param(seg, "f").unwrap_or("") {
                "r1" => FmParam::OpEnvRate(seg4(0)),
                "r2" => FmParam::OpEnvRate(seg4(1)),
                "r3" => FmParam::OpEnvRate(seg4(2)),
                "r4" => FmParam::OpEnvRate(seg4(3)),
                "l1" => FmParam::OpEnvLevel(seg4(0)),
                "l2" => FmParam::OpEnvLevel(seg4(1)),
                "l3" => FmParam::OpEnvLevel(seg4(2)),
                "l4" => FmParam::OpEnvLevel(seg4(3)),
                "ol" => FmParam::OpLevel(i),
                "md" => FmParam::OpMode(i),
                "co" => FmParam::OpCoarse(i),
                "fi" => FmParam::OpFine(i),
                "dt" => FmParam::OpDetune(i),
                "rs" => FmParam::OpRateScale(i),
                "am" => FmParam::OpAms(i),
                "kv" => FmParam::OpKvs(i),
                "bp" => FmParam::OpBreakpoint(i),
                "ld" => FmParam::OpLeftDepth(i),
                "rd" => FmParam::OpRightDepth(i),
                "lc" => FmParam::OpLeftCurve(i),
                "rc" => FmParam::OpRightCurve(i),
                "mu" => FmParam::OpMute(i),
                _ => return true,
            };
            push_cmd(FmCommand::Param(param, v));
        }
        // Voice-global params: k=vc&f=<field>&v=<raw DX7>.
        "vc" => {
            let param = match query_param(seg, "f").unwrap_or("") {
                "pr1" => FmParam::PitchRate(0),
                "pr2" => FmParam::PitchRate(1),
                "pr3" => FmParam::PitchRate(2),
                "pr4" => FmParam::PitchRate(3),
                "pl1" => FmParam::PitchLevel(0),
                "pl2" => FmParam::PitchLevel(1),
                "pl3" => FmParam::PitchLevel(2),
                "pl4" => FmParam::PitchLevel(3),
                "lfs" => FmParam::LfoSpeed,
                "lfd" => FmParam::LfoDelay,
                "lfp" => FmParam::LfoPmd,
                "lfa" => FmParam::LfoAmd,
                "lfw" => FmParam::LfoWave,
                "lks" => FmParam::LfoKeySync,
                "oks" => FmParam::OscKeySync,
                "pms" => FmParam::PitchModSens,
                "tr" => FmParam::Transpose,
                _ => return true,
            };
            push_cmd(FmCommand::Param(param, v));
        }
        // Legacy per-op keys: r/l/a/d/s/e + op number (1..6).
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
/// `?cat=<name>` overrides the landing category (the editor's STORE
/// button targets "USER"; bare uploads land in "DX7").
/// Returns (HTTP status, JSON body).
fn syx_upload(uri: &str, bytes: &[u8]) -> (u16, String) {
    let cat = uri
        .split('?')
        .nth(1)
        .and_then(|q| query_param(q, "cat"))
        .map(control::category_index);
    match parse_syx(bytes) {
        Ok(mut voices) => {
            let n = voices.len();
            if let Some(c) = cat {
                for v in &mut voices {
                    v.category = control::CATEGORIES[c as usize];
                }
            }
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

/// Preset → the full-fidelity voice JSON the Dexed-style editor mirrors.
/// `ops[0]` = web OP1 = DX7 internal `ops[5]` (op blocks are stored in
/// msfa/OP6-first order). All values are raw DX7 units (0..99 etc.).
/// `algo`/`cust` keep their legacy meaning: `cust` marks a converted
/// 4-op preset whose `algo` is the original 8-way routing index.
/// `ri` = the legacy RATIOS-table index (nearest match) for the ratio
/// slider compat.
/// Capture the live FX globals into a plain-data snapshot — captured on the
/// audio core (~free), serialized later on the Core-0 worker.
pub(crate) fn fx_snapshot(e: &Dx7Engine) -> FxSnapshot {
    FxSnapshot {
        dist_on: e.dist_on() as u8,
        dist_type: e.dist().dtype().index(),
        dist_drive: e.dist().drive(),
        dist_mix: e.dist().mix(),
        chorus_on: e.chorus_on() as u8,
        chorus_rate: e.chorus().rate(),
        chorus_depth: e.chorus().depth(),
        chorus_mix: e.chorus().mix(),
        delay_on: e.delay_on() as u8,
        delay_time: e.delay().delay_time(),
        delay_fb: e.delay().feedback(),
        delay_mix: e.delay().mix(),
        reverb_on: e.reverb_on() as u8,
        reverb_room: e.reverb().room_size(),
        reverb_damp: e.reverb().damping(),
        reverb_mix: e.reverb().mix(),
    }
}

/// Detail JSON for one preset. `fx` = captured FX snapshot — when given
/// (the `/patch`/`/preset` current-detail path), the global FX state is
/// appended so the web editor mirrors distortion/chorus/delay/reverb.
/// Stored presets pass None: FX are global, not part of the voice.
pub(crate) fn preset_to_ui_json(p: &Dx7Voice, fx: Option<&FxSnapshot>) -> String {
    let mut s = String::with_capacity(1400);
    s.push_str(&format!(
        "{{\"n\":\"{}\",\"algo\":{},\"cust\":{},\"fb\":{},\"oks\":{},\"sw\":{},",
        json_name(p),
        p.legacy_alg.unwrap_or(p.algorithm),
        p.legacy_alg.is_some(),
        p.feedback,
        p.osc_key_sync as u8,
        p.op_switch
    ));
    s.push_str("\"ops\":[");
    for n in 0..6 {
        let o = &p.ops[5 - n];
        if n > 0 {
            s.push(',');
        }
        s.push_str(&format!(
            "{{\"r\":[{},{},{},{}],\"l\":[{},{},{},{}],\"ol\":{},\"md\":{},\"co\":{},\"fi\":{},\"dt\":{},\"rs\":{},\"am\":{},\"kv\":{},\"bp\":{},\"ld\":{},\"rd\":{},\"lc\":{},\"rc\":{},\"ri\":{}}}",
            o.rates[0], o.rates[1], o.rates[2], o.rates[3],
            o.levels[0], o.levels[1], o.levels[2], o.levels[3],
            o.out_level, o.mode, o.coarse, o.fine, o.detune, o.rate_scale,
            o.ams, o.kvs, o.breakpoint, o.left_depth, o.right_depth,
            o.left_curve, o.right_curve, dx7_ratio_index(o)
        ));
    }
    let flags_str = match p.custom_flags {
        Some(cf) => format!(
            "\"flags\":[{},{},{},{},{},{}],",
            cf[0], cf[1], cf[2], cf[3], cf[4], cf[5]
        ),
        None => String::new(),
    };
    s.push_str(&format!(
        "],{}\"pe\":{{\"r\":[{},{},{},{}],\"l\":[{},{},{},{}]}},\"lf\":{{\"sp\":{},\"dl\":{},\"pm\":{},\"am\":{},\"wv\":{},\"ks\":{}}},\"pms\":{},\"tr\":{},\"vol\":{:.3}",
        flags_str,
        p.pitch_rates[0], p.pitch_rates[1], p.pitch_rates[2], p.pitch_rates[3],
        p.pitch_levels[0], p.pitch_levels[1], p.pitch_levels[2], p.pitch_levels[3],
        p.lfo_speed, p.lfo_delay, p.lfo_pmd, p.lfo_amd, p.lfo_wave,
        p.lfo_key_sync as u8, p.pitch_mod_sens, p.transpose, p.master_volume
    ));
    if let Some(f) = fx {
        // Same dt_*/rv_* field names as the subtractive's /patch mirror.
        s.push_str(&format!(
            ",\"dt_e\":{},\"dt_t\":{},\"dt_d\":{:.3},\"dt_m\":{:.3},\
             \"cho_e\":{},\"cho_r\":{:.3},\"cho_d\":{:.3},\"cho_m\":{:.3},\
             \"dly_e\":{},\"dly_t\":{:.3},\"dly_f\":{:.3},\"dly_m\":{:.3},\
             \"rv_e\":{},\"rv_r\":{:.3},\"rv_d\":{:.3},\"rv_m\":{:.3}",
            f.dist_on, f.dist_type, f.dist_drive, f.dist_mix,
            f.chorus_on, f.chorus_rate, f.chorus_depth, f.chorus_mix,
            f.delay_on, f.delay_time, f.delay_fb, f.delay_mix,
            f.reverb_on, f.reverb_room, f.reverb_damp, f.reverb_mix,
        ));
    }
    s.push('}');
    s
}

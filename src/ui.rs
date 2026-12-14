//! Physical UI for the FM firmware — same wiring, same gestures, FM params.
//!
//! Screens: splash → Home (rotate = prev/next preset, click = params,
//! double-click = preset browser) → Params (per-row edit) → Presets
//! (fw `PresetNavigation` over FM categories). FX buttons act as per-op
//! kill switches (toggle op level 0 ↔ saved).

use rinsynth_fm_esp32::control::{self as fm_control, push_cmd, FmCommand};
use esp_idf_hal::gpio::{InputPin, OutputPin};
use esp_idf_hal::spi::SpiAnyPins;
use log::{info, warn};
use rinsynth_esp32_hw::display::{Canvas, Display, Sh1106Spi, WIDTH};
use rinsynth_esp32_hw::input::{InputFrame, InputSource, PhysicalInputs};
use rinsynth_esp32_hw::status::{self, Status};
use rinsynth_fm::engine::{ALGORITHM_NAMES, RATIOS};
use rinsynth_fm::{dx7_ratio_index, Dx7Voice, FmParam};
use rinsynth_fw::control::{self, presets::PresetCategory};
use rinsynth_fw::ui_navigation::{PresetClick, PresetLevel, PresetNavigation};

const FPS_DELAY_MS: u32 = 40; // 25 FPS
const SPLASH_FRAMES: u32 = 50; // ~2 s

// ---------------------------------------------------------------------------
// Param rows (declarative)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Row {
    Algorithm,
    Feedback,
    Volume,
    Voices,
    ChorusOn,
    DelayOn,
    Ratio(u8),
    Level(u8),
}

const ROWS: &[(&str, Row)] = &[
    ("ALG", Row::Algorithm),
    ("FBK", Row::Feedback),
    ("VOL", Row::Volume),
    ("VOI", Row::Voices),
    ("CHO", Row::ChorusOn),
    ("DLY", Row::DelayOn),
    ("R1", Row::Ratio(0)),
    ("L1", Row::Level(0)),
    ("R2", Row::Ratio(1)),
    ("L2", Row::Level(1)),
    ("R3", Row::Ratio(2)),
    ("L3", Row::Level(2)),
    ("R4", Row::Ratio(3)),
    ("L4", Row::Level(3)),
    ("R5", Row::Ratio(4)),
    ("L5", Row::Level(4)),
    ("R6", Row::Ratio(5)),
    ("L6", Row::Level(5)),
];

impl Row {
    fn minmax(self) -> (f32, f32, f32) {
        match self {
            Row::Algorithm => (0.0, 31.0, 1.0),
            Row::Voices => (1.0, 12.0, 1.0),
            Row::ChorusOn | Row::DelayOn => (0.0, 1.0, 1.0),
            Row::Ratio(_) => (0.0, 15.0, 1.0),
            _ => (0.0, 1.0, 0.02),
        }
    }
    fn param(self) -> FmParam {
        match self {
            Row::Algorithm => FmParam::Algorithm,
            Row::Feedback => FmParam::Feedback,
            Row::Volume => FmParam::MasterVolume,
            Row::Voices => FmParam::VoiceCap,
            Row::ChorusOn => FmParam::ChorusOn,
            Row::DelayOn => FmParam::DelayOn,
            Row::Ratio(i) => FmParam::OpRatio(i),
            Row::Level(i) => FmParam::OpLevel(i),
        }
    }
    fn fmt(self, v: f32) -> String {
        match self {
            Row::Ratio(_) => format!("{}", RATIOS[(v as usize).min(15)]),
            Row::Voices => format!("{}", v as u8),
            Row::ChorusOn | Row::DelayOn => {
                if v >= 0.5 { "ON".to_string() } else { "OFF".to_string() }
            }
            _ => format!("{:.2}", v),
        }
    }
}

/// OLED rows ← a DX7 voice. Display "OP n" reads DX7 internal op 6-n, so
/// the four legacy ops (internal 0..3) show up on rows OP6..OP3.
/// Returns the rows plus the legacy routing index for converted presets.
fn preset_rows(p: &Dx7Voice) -> ([f32; ROWS.len()], Option<u8>) {
    let mut rows = [0.0f32; ROWS.len()];
    rows[0] = p.legacy_alg.unwrap_or(p.algorithm) as f32;
    rows[1] = p.feedback as f32 / 7.0;
    rows[2] = p.master_volume;
    rows[3] = 8.0; // voices — UI default, not a preset field
    rows[4] = 0.0; // chorus — global FX, not a preset field (boots OFF)
    rows[5] = 0.0; // delay — same
    for n in 1..=6usize {
        let o = &p.ops[6 - n];
        rows[6 + (n - 1) * 2] = dx7_ratio_index(o) as f32;
        rows[7 + (n - 1) * 2] = o.out_level as f32 / 99.0;
    }
    (rows, p.legacy_alg)
}

/// 10-byte DX7 name → trimmed display string.
fn dx7_name(v: &Dx7Voice) -> String {
    let end = v.name.iter().position(|&b| b == 0).unwrap_or(10);
    v.name[..end]
        .iter()
        .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' })
        .collect::<String>()
        .trim_end()
        .to_string()
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

enum Screen {
    Home,
    Params,
    Presets(PresetNavigation),
}

struct UiState {
    screen: Screen,
    frame: u32,
    preset_idx: usize,
    /// Last OLED-originated preset request; prevents the pending→applied
    /// mailbox delay from looking like a remote preset change.
    requested_idx: usize,
    rows: [f32; ROWS.len()],
    /// `Some(0..7)` while the loaded voice keeps a legacy 4-op routing —
    /// the ALG row then shows the legacy name instead of "DX7 nn".
    legacy_alg: Option<u8>,
    /// Last audio-task row mirror sequence applied to `rows`.
    rows_seq: u32,
    focus: usize,
    editing: bool,
    op_mute: [Option<f32>; 4], // saved level while killed
    /// Length of the boot-time `bank` slice passed to the UI task.
    boot_bank_len: usize,
    /// Effective bank length: boot bank + `.syx` voices mirrored by audio.
    bank_len: usize,
    /// Mirrored `.syx` tail (`bank ++ extra_bank` is the effective bank).
    extra_bank: Vec<Dx7Voice>,
    categories: Vec<PresetCategory>,
}

impl UiState {
    fn new(bank: &[Dx7Voice]) -> Self {
        let extra_bank = Vec::new();
        let categories = Self::make_categories(bank, &extra_bank);
        let (rows, legacy_alg) = preset_rows(&bank[1.min(bank.len() - 1)]);
        Self {
            screen: Screen::Home,
            frame: 0,
            preset_idx: 1,
            requested_idx: 1,
            rows,
            legacy_alg,
            rows_seq: 0,
            focus: 0,
            editing: false,
            op_mute: [None; 4],
            boot_bank_len: bank.len(),
            bank_len: bank.len(),
            extra_bank,
            categories,
        }
    }

    fn make_categories(bank: &[Dx7Voice], extra: &[Dx7Voice]) -> Vec<PresetCategory> {
        let mut categories: Vec<PresetCategory> = Vec::new();
        for (i, p) in bank.iter().chain(extra.iter()).enumerate() {
            match categories.iter_mut().find(|c| c.name == p.category) {
                Some(c) => c.preset_indices.push(i),
                None => categories.push(PresetCategory {
                    name: p.category.to_string(),
                    preset_indices: vec![i],
                }),
            }
        }
        categories
    }

    fn voice_at<'a>(&'a self, bank: &'a [Dx7Voice], idx: usize) -> Option<&'a Dx7Voice> {
        if idx < bank.len() {
            bank.get(idx)
        } else {
            self.extra_bank.get(idx - bank.len())
        }
    }

    /// Pick up `.syx` voices appended by the audio task. Rebuilds the preset
    /// browser categories so uploaded "DX7" voices are reachable on-device.
    fn refresh_extra_bank(&mut self, bank: &[Dx7Voice]) {
        if fm_control::ui_extra_bank_len() == self.extra_bank.len() {
            return;
        }
        self.extra_bank = fm_control::ui_extra_bank_snapshot();
        self.bank_len = self.boot_bank_len + self.extra_bank.len();
        self.categories = Self::make_categories(bank, &self.extra_bank);
    }

    /// ALG row label: legacy routing name for converted presets,
    /// "DX7 nn" (1-based) for real DX7 voices.
    fn alg_label(&self) -> String {
        match self.legacy_alg {
            Some(a) => ALGORITHM_NAMES[(a as usize).min(7)].to_string(),
            None => format!("DX7 {:02}", (self.rows[0] as u8).min(31) + 1),
        }
    }

    fn load_preset(&mut self, bank: &[Dx7Voice], idx: usize) {
        if self.bank_len == 0 {
            return;
        }
        self.preset_idx = idx.min(self.bank_len - 1);
        self.requested_idx = self.preset_idx;
        // FX are global (not preset fields) — keep the displayed toggle state.
        let fx = [self.rows[4], self.rows[5]];
        if let Some(voice) = self.voice_at(bank, self.preset_idx) {
            let (rows, legacy_alg) = preset_rows(voice);
            self.rows = rows;
            self.legacy_alg = legacy_alg;
            self.rows[4] = fx[0];
            self.rows[5] = fx[1];
        }
        self.op_mute = [None; 4];
        control::set_program_change(self.preset_idx as u8);
    }

    fn tick(&mut self, f: &InputFrame, bank: &[Dx7Voice]) {
        self.frame = self.frame.wrapping_add(1);
        self.refresh_extra_bank(bank);

        // Audio task → OLED parameter mirror. Do not fight a user mid-edit;
        // the newest sequence is applied when editing ends. This runs before
        // the preset mirror so a stale row snapshot cannot overwrite a preset
        // selected in the same tick.
        if let Some((rows, legacy_alg, seq)) = fm_control::take_ui_rows() {
            if seq != self.rows_seq && !self.editing {
                self.rows = rows;
                self.legacy_alg = legacy_alg;
                self.rows_seq = seq;
            }
        }

        // Web/MIDI → OLED preset mirror. `requested_idx` distinguishes a
        // still-pending local rotation from a remote `current_preset_index`.
        let cur = control::current_preset_index();
        if cur != usize::MAX
            && cur < self.bank_len
            && cur != self.preset_idx
            && cur != self.requested_idx
        {
            self.load_preset(bank, cur);
        }

        // FX buttons = per-op kill switches (mirrors the synth's FX kills).
        for (i, press) in f.button_press.iter().enumerate() {
            if *press {
                match self.op_mute[i] {
                    Some(saved) => {
                        self.op_mute[i] = None;
                        let lvl_row = 7 + i * 2; // L1..L4 slots
                        self.rows[lvl_row] = saved;
                        push_cmd(FmCommand::Param(FmParam::OpLevel(i as u8), saved));
                    }
                    None => {
                        let lvl_row = 7 + i * 2;
                        self.op_mute[i] = Some(self.rows[lvl_row]);
                        push_cmd(FmCommand::Param(FmParam::OpLevel(i as u8), 0.0));
                    }
                }
            }
        }

        match &mut self.screen {
            Screen::Home => {
                if f.encoder_delta != 0 {
                    let next = (self.preset_idx as i32 + f.encoder_delta)
                        .rem_euclid(self.bank_len as i32) as usize;
                    self.load_preset(bank, next);
                }
                if f.encoder_click {
                    self.screen = Screen::Params;
                    self.editing = false;
                } else if f.encoder_dbl_click {
                    self.screen =
                        Screen::Presets(PresetNavigation::open(Some(self.preset_idx), &self.categories));
                }
            }
            Screen::Params => {
                if f.encoder_dbl_click {
                    self.screen = Screen::Home;
                } else if f.encoder_click {
                    self.editing = !self.editing;
                } else {
                    let delta = if self.editing { f.param_delta } else { f.encoder_delta };
                    if delta != 0 {
                        if self.editing {
                            let (lo, hi, step) = ROWS[self.focus].1.minmax();
                            let v = (self.rows[self.focus] + delta as f32 * step).clamp(lo, hi);
                            if v != self.rows[self.focus] {
                                self.rows[self.focus] = v;
                                push_cmd(FmCommand::Param(ROWS[self.focus].1.param(), v));
                                if matches!(ROWS[self.focus].1, Row::Algorithm) {
                                    // A DX7 algorithm choice retires the
                                    // legacy routing override (engine
                                    // clears custom_flags) — drop the name.
                                    self.legacy_alg = None;
                                }
                            }
                        } else {
                            let n = ROWS.len() as i32;
                            self.focus = (self.focus as i32 + delta).rem_euclid(n) as usize;
                        }
                    }
                }
            }
            Screen::Presets(nav) => {
                if f.encoder_dbl_click {
                    if !nav.back() {
                        self.screen = Screen::Home;
                    }
                } else if f.encoder_click {
                    match nav.click(&self.categories, Some(self.preset_idx)) {
                        PresetClick::EnterCategory => {}
                        PresetClick::Load(i) => {
                            self.load_preset(bank, i as usize);
                            self.screen = Screen::Home;
                        }
                    }
                } else if f.encoder_delta != 0 {
                    nav.rotate(f.encoder_delta, &self.categories);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn render(st: &UiState, bank: &[Dx7Voice]) -> Canvas {
    let mut c = Canvas::new();
    // OTA is a device-wide modal: audio is muted and the display shows only
    // upload progress until the reboot (single flush — never alternates).
    if rinsynth_esp32_hw::ota::is_active() {
        render_ota(&mut c);
        return c;
    }
    let preset = st.voice_at(bank, st.preset_idx).unwrap_or(&bank[0]);
    match &st.screen {
        Screen::Home => render_home(st, preset, &mut c),
        Screen::Params => {
            c.draw_str_centered(2, "PARAMS", 1, true);
            c.hline(0, 10, WIDTH as i32, true);
            // 4 visible rows starting at focus-anchored window.
            let top = if st.focus >= 3 { st.focus - 3 } else { 0 };
            for row in 0..4usize {
                let i = top + row;
                if i >= ROWS.len() {
                    break;
                }
                let y = 14 + row as i32 * 12;
                let (label, r) = ROWS[i];
                let focused = i == st.focus;
                if focused {
                    c.fill_rect(0, y, WIDTH as i32, 11, !st.editing);
                    c.fill_rect(0, y, 2, 11, true); // marker always on
                }
                c.draw_str(6, y + 2, label, 1, !focused || st.editing);
                let val = if matches!(r, Row::Algorithm) {
                    st.alg_label()
                } else {
                    r.fmt(st.rows[i])
                };
                let w = Canvas::str_width(&val, 1);
                c.draw_str(WIDTH as i32 - 4 - w, y + 2, &val, 1, !focused || st.editing);
            }
        }
        Screen::Presets(nav) => {
            c.draw_str_centered(2, "PRESETS", 1, true);
            c.hline(0, 10, WIDTH as i32, true);
            match nav.level {
                PresetLevel::Category { selected } => {
                    let top = selected.saturating_sub(3);
                    for row in 0..4usize {
                        let i = top + row;
                        if i >= st.categories.len() {
                            break;
                        }
                        let y = 14 + row as i32 * 12;
                        let focused = i == selected;
                        if focused {
                            c.fill_rect(0, y, WIDTH as i32, 11, true);
                        }
                        c.draw_str(4, y + 2, &st.categories[i].name, 1, !focused);
                    }
                }
                PresetLevel::Items { category, selected } => {
                    let items = &st.categories[category].preset_indices;
                    let top = selected.saturating_sub(3);
                    for row in 0..4usize {
                        let i = top + row;
                        if i >= items.len() {
                            break;
                        }
                        let y = 14 + row as i32 * 12;
                        let focused = i == selected;
                        if focused {
                            c.fill_rect(0, y, WIDTH as i32, 11, true);
                        }
                        let name = st
                            .voice_at(bank, items[i])
                            .map(dx7_name)
                            .unwrap_or_else(|| "?".to_string());
                        c.draw_str(4, y + 2, &name, 1, !focused);
                    }
                }
            }
        }
    }
    c
}

// ---------------------------------------------------------------------------
// Home status strip (same visual contract as the subtractive firmware)
// ---------------------------------------------------------------------------

const GLYPH_WIFI_ON: [u8; 8] = [
    0b00111100,
    0b01000010,
    0b10011001,
    0b00100100,
    0b01000010,
    0b00011000,
    0b00011000,
    0b00000000,
];

const GLYPH_WIFI_WAIT: [u8; 8] = [
    0b00100100,
    0b00000000,
    0b00011000,
    0b00000000,
    0b00000000,
    0b00011000,
    0b00011000,
    0b00000000,
];

const GLYPH_MIDI: [u8; 8] = [
    0b00111100,
    0b01011010,
    0b10100101,
    0b10000001,
    0b10100101,
    0b01000010,
    0b00111100,
    0b00000000,
];

const GLYPH_VOICE: [u8; 8] = [
    0b00001000,
    0b00011010,
    0b01111001,
    0b01111011,
    0b01111001,
    0b00011010,
    0b00001000,
    0b00000000,
];

fn render_home(st: &UiState, preset: &Dx7Voice, c: &mut Canvas) {
    let snap = status::snapshot();

    // Left: web stack state.
    match snap.status {
        Status::Error => {
            c.fill_rect(1, 1, 29, 9, true);
            c.draw_str(3, 2, "!WEB", 1, false);
        }
        _ if control::web_ready() => {
            c.draw_icon8(2, 2, &GLYPH_WIFI_ON, true);
            c.draw_str(12, 2, "WEB", 1, true);
        }
        _ => {
            if (st.frame / 8) % 2 == 0 {
                c.draw_icon8(2, 2, &GLYPH_WIFI_WAIT, true);
            }
            c.draw_str(12, 2, "AP..", 1, true);
        }
    }

    // Middle: MIDI connectivity + brief inverted flash on note activity.
    if snap.midi_active {
        c.fill_rect(36, 1, 34, 9, true);
        c.draw_icon8(38, 2, &GLYPH_MIDI, false);
        c.draw_str(48, 2, "MIDI", 1, false);
    } else if control::midi_seen() {
        c.draw_icon8(38, 2, &GLYPH_MIDI, true);
        c.draw_str(48, 2, "MIDI", 1, true);
    } else {
        c.draw_icon8(38, 2, &GLYPH_MIDI, true);
        c.draw_str(48, 2, "--", 1, true);
    }

    // Right: active/user-capped voices, replaced by a shed warning flash.
    if snap.overload_active {
        c.fill_rect(76, 1, 51, 9, true);
        c.draw_str(80, 2, "!SHED!", 1, false);
    } else {
        c.draw_icon8(74, 2, &GLYPH_VOICE, true);
        let v = format!("{}/{}", control::active_voices(), control::user_voice_cap());
        c.draw_str(84, 2, &v, 1, true);
    }
    c.hline(0, 11, WIDTH as i32, true);

    // Preset identity: index/category header over the short DX7 name.
    let hdr = format!(
        "P{:03} · {} · {}",
        st.preset_idx + 1,
        preset.category,
        st.alg_label()
    );
    c.draw_str_centered(14, &hdr, 1, true);

    let name = dx7_name(preset);
    if name.chars().count() <= 10 {
        c.draw_str_centered(24, &name, 2, true);
    } else {
        // Converted legacy names can exceed the nominal 10-char DX7 field;
        // keep the subtractive firmware's cheap ping-pong marquee.
        let total_w = Canvas::str_width(&name, 2);
        let max_scroll = (total_w - 120).max(0);
        let cycle = (max_scroll as u32) + 40;
        let pos = st.frame % (cycle * 2);
        let phase = if pos < cycle { pos } else { cycle * 2 - pos };
        let offset = (phase as i32 - 20).clamp(0, max_scroll);
        c.draw_str(4 - offset, 24, &name, 2, true);
    }
    c.hline(0, 40, WIDTH as i32, true);

    c.draw_str(2, 50, "AP rinsynth-fm", 1, true);
    let st_line = format!(
        "v{} {}",
        control::active_voices(),
        if control::riff_done() { "RDY" } else { "..." }
    );
    c.draw_str(96, 50, &st_line, 1, true);
}

/// Full-screen OTA progress — same layout as the reference firmware.
fn render_ota(c: &mut Canvas) {
    let (rx, total) = rinsynth_esp32_hw::ota::progress();
    c.draw_str_centered(8, "FIRMWARE UPDATE", 1, true);
    c.draw_str_centered(20, "AUDIO MUTED", 1, true);
    let pct = if total > 0 { ((rx.min(total)) * 100 / total) as i32 } else { 0 };
    c.rect(8, 34, (WIDTH - 16) as i32, 12, true);
    if pct > 0 {
        c.fill_rect(9, 35, (WIDTH - 18) as i32 * pct / 100, 10, true);
    }
    let msg = if total > 0 {
        format!("RECV {}/{} KB", rx / 1024, total / 1024)
    } else {
        "RECEIVING...".to_string()
    };
    c.draw_str_centered(52, &msg, 1, true);
}

// ---------------------------------------------------------------------------
// Task
// ---------------------------------------------------------------------------

fn ui_task_loop(drv: &mut Sh1106Spi<'static>, inputs: &mut Option<PhysicalInputs<'static>>, bank: Vec<Dx7Voice>) {
    let mut canvas = Canvas::new();
    // Splash first — panel announces the firmware even before nav is usable.
    canvas.draw_str_centered(18, "RUST IN SYNTH", 2, true);
    canvas.draw_str_centered(42, "DX7 6-OP FM", 1, true);
    drv.flush(&canvas);
    let mut splash = 0u32;
    let mut st = UiState::new(&bank);
    loop {
        if let Some(inp) = inputs.as_mut() {
            let f = inp.poll();
            if splash < SPLASH_FRAMES {
                splash += 1;
            } else {
                st.tick(&f, &bank);
            }
        } else {
            splash += 1;
        }
        // render() handles the OTA modal itself — one canvas, one flush.
        if splash >= SPLASH_FRAMES || rinsynth_esp32_hw::ota::is_active() {
            let c = render(&st, &bank);
            drv.flush(&c);
        }
        esp_idf_hal::delay::FreeRtos::delay_ms(FPS_DELAY_MS);
    }
}

/// Initialize SPI OLED + encoder + FX buttons, then spawn the UI task.
/// Pins are caller-selected (same pinout table as the reference firmware).
#[allow(clippy::too_many_arguments)]
pub fn init<SPI, SCLK, MOSI, RES, DC, CS>(
    spi: SPI,
    sclk: SCLK,
    mosi: MOSI,
    res: RES,
    dc: DC,
    cs: CS,
    btn0: impl InputPin + Send + 'static,
    btn1: impl InputPin + Send + 'static,
    btn2: impl InputPin + Send + 'static,
    btn3: impl InputPin + Send + 'static,
    enc_clk: impl InputPin + Send + 'static,
    enc_dt: impl InputPin + Send + 'static,
    enc_sw: impl InputPin + Send + 'static,
    bank: Vec<Dx7Voice>,
) where
    SPI: SpiAnyPins + Send + 'static,
    SCLK: OutputPin + Send + 'static,
    MOSI: OutputPin + Send + 'static,
    RES: OutputPin + Send + 'static,
    DC: OutputPin + Send + 'static,
    CS: OutputPin + Send + 'static,
{
    let mut inputs = match PhysicalInputs::new(btn0, btn1, btn2, btn3, enc_clk, enc_dt, enc_sw) {
        Ok(inp) => Some(inp),
        Err(e) => {
            warn!("fm-ui: physical inputs init failed: {e:?}");
            None
        }
    };
    match Sh1106Spi::new(spi, sclk, mosi, res, dc, cs) {
        Ok(mut drv) => {
            info!("fm-ui: SH1106 SPI + inputs initialized");
            if let Err(e) = std::thread::Builder::new()
                .stack_size(8 * 1024)
                .name("fm-ui".into())
                .spawn(move || ui_task_loop(&mut drv, &mut inputs, bank))
            {
                warn!("fm-ui: failed to spawn task: {e}");
            }
        }
        Err(e) => warn!("fm-ui: SPI display init failed: {e:?}"),
    }
}


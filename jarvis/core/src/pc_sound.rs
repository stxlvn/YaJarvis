//! Звук с компьютера по домашней сети (стерео 48 кГц s16le).
//!
//! Обход отсутствия линейного входа и HDMI ARC на Станции Макс: программа для Windows забирает
//! звук компьютера (Process Loopback / WASAPI loopback) и шлёт его в `POST /api/sound/computer`.
//! Работает на всех Станциях: на Android через `aaudio-sink`, на остальных через `mp3_stream`.

use crate::mp3_stream::{self, Aplay, Output, Pipe};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, sync::oneshot};

pub const MAGIC: &[u8; 8] = b"YJSOUND1";
pub const MAX_CONFIG_JSON: usize = 2048;

pub const RATE: usize = 48_000;
pub const CHANNELS: usize = 2;
pub const FRAME_BYTES: usize = CHANNELS * 2;
pub const BLOCK_FRAMES: usize = RATE / 100; // 10 мс
pub const BLOCK_BYTES: usize = BLOCK_FRAMES * FRAME_BYTES;

pub const MIN_RESERVE_MS: u32 = 20;
pub const MAX_RESERVE_MS: u32 = 200;
pub const RESERVE_UP_MS: u32 = 15;
pub const RESERVE_DOWN_MS: u32 = 10;
pub const CALM_BLOCKS: u32 = 6000; // 60 с по 10 мс
pub const TRIM_EXCESS_FRAMES: usize = 120 * (RATE / 1000); // 120 мс
pub const XFADE_FRAMES: usize = 5 * (RATE / 1000); // 5 мс
pub const IDLE_SILENCE_BLOCKS: u32 = 50; // 500 мс
pub const MAX_DRIFT: f64 = 0.003; // ±0,3 %

pub const DUCK_GAIN: f32 = crate::music::MUSIC_DUCK_MAX_GAIN as f32;
pub const RAMP_DOWN_STEP: f32 = 1.0 / (RATE as f32 * 0.15); // 150 мс
pub const RAMP_UP_STEP: f32 = 1.0 / (RATE as f32 * 0.35); // 350 мс

pub const READ_TIMEOUT: Duration = Duration::from_secs(10);
pub const PC_RESUME_SILENCE: Duration = Duration::from_secs(10);
pub const SETTLE_WINDOW: Duration = Duration::from_millis(1500);

static PLAYING: AtomicBool = AtomicBool::new(false);

pub fn is_playing() -> bool {
    PLAYING.load(Ordering::Relaxed)
}

pub(crate) fn set_playing(on: bool) {
    PLAYING.store(on, Ordering::Relaxed);
}

/* ---- Встроенная программа и дописывание адреса/ключа ---- */

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    pub host: String,
    pub local: String,
    pub port: u16,
    pub key: String,
    pub name: String,
}

pub fn bundled_app() -> Option<&'static [u8]> {
    #[cfg(bundled_pc_sound)]
    {
        Some(include_bytes!(env!("JARVIS_PC_SOUND_PATH")))
    }
    #[cfg(not(bundled_pc_sound))]
    {
        None
    }
}

pub fn app_available(data_dir: &Path) -> bool {
    bundled_app().is_some() || data_dir.join("pc-sound.exe").is_file()
}

pub fn app_template(data_dir: &Path) -> Option<Vec<u8>> {
    if let Some(bytes) = bundled_app() {
        return Some(bytes.to_vec());
    }
    std::fs::read(data_dir.join("pc-sound.exe")).ok()
}

/// Дописывает в хвост `.exe` компактный JSON: `[JSON][длина u32 LE]["YJSOUND1"]`.
/// Компактность важна: разборщик в `pc_sound.c` ищет `"name":` без пробелов.
pub fn stamp_exe(template: &[u8], cfg: &AppConfig) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(cfg).map_err(|e| e.to_string())?;
    if json.len() >= MAX_CONFIG_JSON {
        return Err("Настройки программы слишком длинные".into());
    }
    let mut out = Vec::with_capacity(template.len() + json.len() + 12);
    out.extend_from_slice(template);
    out.extend_from_slice(&json);
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(MAGIC);
    Ok(out)
}

fn split_host_header(raw: &str) -> (&str, Option<u16>) {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()).filter(|&p| p > 0);
            return (host.trim_end_matches('.'), port);
        }
        return (trimmed.trim_matches(['[', ']']).trim_end_matches('.'), None);
    }
    if let Some((host, p)) = trimmed.rsplit_once(':')
        && !p.is_empty()
        && p.bytes().all(|b| b.is_ascii_digit())
    {
        return (host.trim_end_matches('.'), p.parse::<u16>().ok().filter(|&v| v > 0));
    }
    (trimmed.trim_end_matches('.'), None)
}

/// Подбирает адрес колонки, запасное имя `.local` и порт для скачиваемой программы.
pub fn resolve_app_target(
    host_header: Option<&str>,
    is_https: bool,
    mdns_domain: &str,
    panel_port: u16,
    lan_ip: Option<&str>,
) -> (String, String, u16) {
    let (hdr_host, hdr_port) = host_header.map(split_host_header).unwrap_or(("", None));
    let port = if !is_https { hdr_port.unwrap_or(panel_port) } else { panel_port };
    let local = mdns_domain.to_string();
    let hdr_lower = hdr_host.to_ascii_lowercase();
    let host = if hdr_host
        .parse::<Ipv4Addr>()
        .is_ok_and(|ip| ip.is_private() || ip.is_link_local() || ip.is_loopback())
    {
        hdr_host.to_string()
    } else if let Some(ip) = lan_ip.map(str::trim).filter(|s| !s.is_empty()) {
        ip.to_string()
    } else if !hdr_lower.is_empty() && (hdr_lower.ends_with(".local") || !hdr_lower.contains('.')) {
        hdr_lower
    } else {
        mdns_domain.to_string()
    };
    (host, local, port)
}

/* ---- Разбор кусков потока: u16 LE длина + PCM (пустой = пульс) ---- */

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Heartbeat,
    Pcm(Vec<u8>),
}

#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    pub fn next(&mut self) -> Result<Option<Frame>, &'static str> {
        if self.buf.len() < 2 {
            return Ok(None);
        }
        let len = u16::from_le_bytes([self.buf[0], self.buf[1]]) as usize;
        if len == 0 {
            self.buf.drain(..2);
            return Ok(Some(Frame::Heartbeat));
        }
        if !len.is_multiple_of(FRAME_BYTES) {
            return Err("неверный размер кадра");
        }
        if self.buf.len() < 2 + len {
            return Ok(None);
        }
        let pcm = self.buf[2..2 + len].to_vec();
        self.buf.drain(..2 + len);
        Ok(Some(Frame::Pcm(pcm)))
    }
}

/* ---- Запас на неровную сеть и подстройка часов ---- */

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PullResult {
    pub audible: bool,
    pub underrun: bool,
    pub close_sink: bool,
}

pub struct JitterQueue {
    queue: VecDeque<[i16; 2]>,
    reserve_ms: u32,
    priming: bool,
    rate: f64,
    phase: f64,
    window_blocks: u32,
    window_min: usize,
    calm_blocks: u32,
    silent_blocks: u32,
    last_audible: bool,
    starved_audible: bool,
    starved_blocks: u32,
    last_frame: [i16; 2],
}

impl Default for JitterQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl JitterQueue {
    pub fn new() -> Self {
        Self {
            queue: VecDeque::with_capacity(RATE / 2),
            reserve_ms: MIN_RESERVE_MS,
            priming: true,
            rate: 1.0,
            phase: 0.0,
            window_blocks: 0,
            window_min: usize::MAX,
            calm_blocks: 0,
            silent_blocks: 0,
            last_audible: false,
            starved_audible: false,
            starved_blocks: 0,
            last_frame: [0, 0],
        }
    }

    pub fn reserve_ms(&self) -> u32 {
        self.reserve_ms
    }

    pub fn reserve_frames(&self) -> usize {
        (self.reserve_ms as usize) * (RATE / 1000)
    }

    #[cfg(test)]
    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    #[cfg(test)]
    pub fn rate(&self) -> f64 {
        self.rate
    }

    #[cfg(test)]
    pub fn is_priming(&self) -> bool {
        self.priming
    }

    pub fn has_pending(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn push_pcm(&mut self, pcm: &[u8]) {
        let mut any_nonzero = false;
        for frame in pcm.chunks_exact(FRAME_BYTES) {
            let l = i16::from_le_bytes([frame[0], frame[1]]);
            let r = i16::from_le_bytes([frame[2], frame[3]]);
            if l != 0 || r != 0 {
                any_nonzero = true;
            }
            self.queue.push_back([l, r]);
        }
        if any_nonzero {
            self.silent_blocks = 0;
            if self.starved_audible && self.starved_blocks < IDLE_SILENCE_BLOCKS {
                self.reserve_ms = (self.reserve_ms + RESERVE_UP_MS).min(MAX_RESERVE_MS);
                self.calm_blocks = 0;
                self.starved_audible = false;
            }
        }
        let target = self.reserve_frames();
        if self.queue.len() > target + TRIM_EXCESS_FRAMES {
            let drop_n = self.queue.len() - target;
            let xfade = XFADE_FRAMES.min(target).min(drop_n);
            for i in 0..xfade {
                let t = (i + 1) as f32 / (xfade + 1) as f32;
                let old = self.queue[i];
                let new = self.queue[drop_n + i];
                self.queue[drop_n + i] = [
                    ((old[0] as f32) * (1.0 - t) + (new[0] as f32) * t).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                    ((old[1] as f32) * (1.0 - t) + (new[1] as f32) * t).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                ];
            }
            self.queue.drain(..drop_n);
            self.window_min = self.queue.len();
            self.phase = 0.0;
        }
    }

    pub fn pull_block(&mut self, out: &mut Vec<u8>) -> PullResult {
        out.clear();
        out.reserve(BLOCK_BYTES);
        let mut res = PullResult::default();

        if self.priming {
            if self.queue.len() >= self.reserve_frames() {
                self.priming = false;
                self.window_blocks = 0;
                self.window_min = usize::MAX;
            } else {
                out.resize(BLOCK_BYTES, 0);
                self.silent_blocks = self.silent_blocks.saturating_add(1);
                if self.starved_audible {
                    self.starved_blocks = self.starved_blocks.saturating_add(1);
                    if self.starved_blocks >= IDLE_SILENCE_BLOCKS {
                        self.starved_audible = false;
                    }
                }
                res.close_sink = self.silent_blocks >= IDLE_SILENCE_BLOCKS;
                return res;
            }
        }

        let mut produced = 0usize;
        let mut any_nonzero = false;

        if self.rate == 1.0 && self.phase == 0.0 && self.queue.len() >= BLOCK_FRAMES {
            for _ in 0..BLOCK_FRAMES {
                let f = self.queue.pop_front().unwrap();
                if f[0] != 0 || f[1] != 0 {
                    any_nonzero = true;
                }
                self.last_frame = f;
                out.extend_from_slice(&f[0].to_le_bytes());
                out.extend_from_slice(&f[1].to_le_bytes());
            }
            produced = BLOCK_FRAMES;
        } else {
            while produced < BLOCK_FRAMES {
                let needed = if self.phase == 0.0 && self.rate == 1.0 { 1 } else { 2 };
                if self.queue.len() < needed {
                    break;
                }
                let s0 = self.queue[0];
                let f = if self.phase == 0.0 && self.rate == 1.0 {
                    self.queue.pop_front();
                    s0
                } else {
                    let s1 = self.queue[1];
                    let t = self.phase;
                    let l = (s0[0] as f64 * (1.0 - t) + s1[0] as f64 * t)
                        .round()
                        .clamp(i16::MIN as f64, i16::MAX as f64) as i16;
                    let r = (s0[1] as f64 * (1.0 - t) + s1[1] as f64 * t)
                        .round()
                        .clamp(i16::MIN as f64, i16::MAX as f64) as i16;
                    self.phase += self.rate;
                    while self.phase >= 1.0 && !self.queue.is_empty() {
                        self.queue.pop_front();
                        self.phase -= 1.0;
                    }
                    [l, r]
                };
                if f[0] != 0 || f[1] != 0 {
                    any_nonzero = true;
                }
                self.last_frame = f;
                out.extend_from_slice(&f[0].to_le_bytes());
                out.extend_from_slice(&f[1].to_le_bytes());
                produced += 1;
            }
        }

        if produced < BLOCK_FRAMES {
            let tail = self.queue.len();
            if tail > 0 {
                let take = tail.min(BLOCK_FRAMES - produced);
                for i in 0..take {
                    let raw = self.queue.pop_front().unwrap();
                    let g = 1.0 - (i + 1) as f32 / (take + 1) as f32;
                    let l = (raw[0] as f32 * g).round() as i16;
                    let r = (raw[1] as f32 * g).round() as i16;
                    if l != 0 || r != 0 {
                        any_nonzero = true;
                    }
                    self.last_frame = [l, r];
                    out.extend_from_slice(&l.to_le_bytes());
                    out.extend_from_slice(&r.to_le_bytes());
                    produced += 1;
                }
            } else if self.last_frame != [0, 0] {
                let fade = 96usize.min(BLOCK_FRAMES - produced);
                let start = self.last_frame;
                for i in 0..fade {
                    let g = 1.0 - (i + 1) as f32 / (fade + 1) as f32;
                    let l = (start[0] as f32 * g).round() as i16;
                    let r = (start[1] as f32 * g).round() as i16;
                    out.extend_from_slice(&l.to_le_bytes());
                    out.extend_from_slice(&r.to_le_bytes());
                    produced += 1;
                }
                self.last_frame = [0, 0];
            }
            if produced < BLOCK_FRAMES {
                out.resize(BLOCK_BYTES, 0);
            }
            self.priming = true;
            self.rate = 1.0;
            self.phase = 0.0;
            self.window_blocks = 0;
            self.window_min = usize::MAX;
            if self.last_audible {
                self.starved_audible = true;
                self.starved_blocks = 0;
                self.last_audible = false;
                res.underrun = true;
            } else {
                self.silent_blocks = self.silent_blocks.saturating_add(1);
                res.close_sink = self.silent_blocks >= IDLE_SILENCE_BLOCKS;
            }
            res.audible = any_nonzero;
            return res;
        }

        // Окно подстройки скорости: 0,5 с (50 блоков по 10 мс).
        self.window_min = self.window_min.min(self.queue.len());
        self.window_blocks += 1;
        if self.window_blocks >= 50 {
            let err_frames = self.window_min as f64 - self.reserve_frames() as f64;
            if (self.rate - 1.0).abs() < f64::EPSILON {
                if err_frames.abs() > 240.0 {
                    self.rate = 1.0 + (err_frames / (48.0 * 10_000.0)).clamp(-MAX_DRIFT, MAX_DRIFT);
                }
            } else if err_frames.abs() <= 96.0 {
                self.rate = 1.0;
                self.phase = 0.0;
            } else {
                self.rate = 1.0 + (err_frames / (48.0 * 10_000.0)).clamp(-MAX_DRIFT, MAX_DRIFT);
            }
            self.window_blocks = 0;
            self.window_min = usize::MAX;
        }

        res.audible = any_nonzero;
        if any_nonzero {
            self.silent_blocks = 0;
            self.last_audible = true;
            self.calm_blocks = self.calm_blocks.saturating_add(1);
            if self.calm_blocks >= CALM_BLOCKS {
                self.reserve_ms = self.reserve_ms.saturating_sub(RESERVE_DOWN_MS).max(MIN_RESERVE_MS);
                self.calm_blocks = 0;
            }
        } else {
            self.last_audible = false;
            self.silent_blocks = self.silent_blocks.saturating_add(1);
            if self.silent_blocks >= IDLE_SILENCE_BLOCKS {
                self.priming = true;
                self.rate = 1.0;
                self.phase = 0.0;
                self.window_blocks = 0;
                self.window_min = usize::MAX;
                res.close_sink = true;
            }
        }
        res
    }
}

/* ---- Плавное приглушение и пауза ---- */

pub fn target_gain(muted: bool, ducked: bool) -> f32 {
    if muted {
        0.0
    } else if ducked {
        DUCK_GAIN
    } else {
        1.0
    }
}

pub struct GainRamp {
    cur: f32,
}

impl Default for GainRamp {
    fn default() -> Self {
        Self::new()
    }
}

impl GainRamp {
    pub fn new() -> Self {
        Self { cur: 1.0 }
    }

    #[cfg(test)]
    pub fn current(&self) -> f32 {
        self.cur
    }

    pub fn is_zero(&self) -> bool {
        self.cur == 0.0
    }

    pub fn apply(&mut self, pcm: &mut [u8], target: f32) {
        if self.cur == 1.0 && target == 1.0 {
            return;
        }
        if self.cur == 0.0 && target == 0.0 {
            pcm.fill(0);
            return;
        }
        for frame in pcm.chunks_exact_mut(FRAME_BYTES) {
            if self.cur < target {
                self.cur = (self.cur + RAMP_UP_STEP).min(target);
            } else if self.cur > target {
                self.cur = (self.cur - RAMP_DOWN_STEP).max(target);
            }
            let l = (i16::from_le_bytes([frame[0], frame[1]]) as f32 * self.cur)
                .round()
                .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            let r = (i16::from_le_bytes([frame[2], frame[3]]) as f32 * self.cur)
                .round()
                .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            frame[0..2].copy_from_slice(&l.to_le_bytes());
            frame[2..4].copy_from_slice(&r.to_le_bytes());
        }
    }
}

/* ---- Приоритет: главнее тот, кто начал позже ---- */

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PriorityDecision {
    pub pause_speaker_music: bool,
    pub mute_pc: bool,
}

#[derive(Default)]
pub struct PriorityArbitrator {
    started_session: bool,
    last_pc_audible: Option<Instant>,
    last_speaker_music: bool,
    yielded_to_music: bool,
    settle_until: Option<Instant>,
}

impl PriorityArbitrator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn step(&mut self, now: Instant, pc_audible: bool, speaker_music: bool) -> PriorityDecision {
        if !speaker_music && self.last_speaker_music {
            self.yielded_to_music = false;
        }
        let pc_fresh = pc_audible
            && (!self.started_session
                || self
                    .last_pc_audible
                    .is_some_and(|t| now.saturating_duration_since(t) >= PC_RESUME_SILENCE));
        if pc_audible {
            self.started_session = true;
            self.last_pc_audible = Some(now);
        }
        let in_settle = self.settle_until.is_some_and(|t| now < t);
        let mut pause_speaker_music = false;
        if pc_fresh && speaker_music {
            self.yielded_to_music = false;
            self.settle_until = Some(now + SETTLE_WINDOW);
            pause_speaker_music = true;
        } else if speaker_music && !self.last_speaker_music && !in_settle {
            self.yielded_to_music = true;
        }
        self.last_speaker_music = speaker_music;
        PriorityDecision {
            pause_speaker_music,
            mute_pc: self.yielded_to_music && speaker_music,
        }
    }
}

/* ---- Вывод звука ---- */

/// Есть ли в системе AAudio (Android 8 и новее). На Станции 1 (Android 6) его нет: `aaudio-sink`,
/// оставшийся от ручной установки, закрывается сразу после запуска, и музыка молчит.
pub(crate) fn aaudio_available() -> bool {
    crate::hardware::is_android() && Path::new("/system/lib64/libaaudio.so").is_file()
}

pub(crate) fn aaudio_helper(data: &Path) -> Option<PathBuf> {
    data.join("aaudio-sink")
        .is_file()
        .then(|| data.join("aaudio-sink"))
        .or_else(|| {
            data.ancestors()
                .skip(1)
                .map(|dir| dir.join("aaudio-sink"))
                .chain([
                    PathBuf::from("/data/local/jarvis/aaudio-sink"),
                    PathBuf::from("/data/opt/jarvisd/aaudio-sink"),
                ])
                .find(|path| path.is_file())
        })
}

fn downmix_stereo(stereo: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(stereo.len() / 2);
    for frame in stereo.chunks_exact(FRAME_BYTES) {
        let l = i16::from_le_bytes([frame[0], frame[1]]) as i32;
        let r = i16::from_le_bytes([frame[2], frame[3]]) as i32;
        out.extend_from_slice(&(((l + r) / 2) as i16).to_le_bytes());
    }
}

pub(crate) struct RealSink {
    pipe: Pipe,
    _out: Output,
    mono: bool,
    pub bt_pcm: Option<String>,
    downmix_buf: Vec<u8>,
}

impl RealSink {
    fn open(data: &Path) -> Result<Self, String> {
        let bt_pcm = crate::bluetooth::output_pcm_for(crate::bluetooth::AudioRole::Music);
        if bt_pcm.is_none()
            && aaudio_available()
            && let Some(bin) = aaudio_helper(data)
        {
            let mut cmd = tokio::process::Command::new(bin);
            cmd.env_remove("LD_LIBRARY_PATH")
                .args(["--rate", "48000", "--channels", "2", "--chunk", "240", "--buffer-bursts", "1", "--perf", "12"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let mut child = cmd.spawn().map_err(|e| format!("aaudio-sink: {e}"))?;
            let stdin = child.stdin.take().ok_or("нет входа aaudio-sink")?;
            #[cfg(all(unix, target_os = "linux"))]
            crate::audio::pipe_size(std::os::unix::io::AsRawFd::as_raw_fd(&stdin), 4096);
            return Ok(Self {
                pipe: Box::new(stdin),
                _out: Output::Process(Aplay(Some(child))),
                mono: false,
                bt_pcm: None,
                downmix_buf: Vec::new(),
            });
        }
        let helper = mp3_stream::mini1_helper(data);
        let (pipe, out) = Output::open(helper.as_deref(), bt_pcm.as_deref())?;
        #[cfg(all(unix, target_os = "linux"))]
        if let Output::Process(Aplay(Some(ref child))) = out
            && let Some(ref stdin) = child.stdin
        {
            crate::audio::pipe_size(std::os::unix::io::AsRawFd::as_raw_fd(stdin), 4096);
        }
        let mono = bt_pcm.is_none() && helper.is_some();
        Ok(Self {
            pipe,
            _out: out,
            mono,
            bt_pcm,
            downmix_buf: Vec::new(),
        })
    }

    async fn write_block(&mut self, pcm: &[u8]) -> io::Result<()> {
        if self.mono {
            downmix_stereo(pcm, &mut self.downmix_buf);
            tokio::time::timeout(Duration::from_secs(2), self.pipe.write_all(&self.downmix_buf))
                .await
                .map_err(|_| io::Error::other("тайм-аут вывода"))?
        } else {
            if self.bt_pcm.is_none() && !crate::hardware::is_android() {
                crate::audio::send_vqe_ref_stereo_48k(pcm);
            }
            tokio::time::timeout(Duration::from_secs(2), self.pipe.write_all(pcm))
                .await
                .map_err(|_| io::Error::other("тайм-аут вывода"))?
        }
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestSinkState {
    pub opens: usize,
    pub closes: usize,
    pub is_open: bool,
    pub chunks: Vec<Vec<u8>>,
}

pub(crate) enum ActiveSink {
    Real(RealSink),
    #[cfg(test)]
    Fake(Arc<Mutex<TestSinkState>>),
}

impl ActiveSink {
    pub(crate) fn matches_bt(&self, cur_bt: &Option<String>) -> bool {
        match self {
            ActiveSink::Real(real) => &real.bt_pcm == cur_bt,
            #[cfg(test)]
            ActiveSink::Fake(_) => true,
        }
    }

    pub(crate) async fn write_block(&mut self, pcm: &[u8]) -> io::Result<()> {
        match self {
            ActiveSink::Real(real) => real.write_block(pcm).await,
            #[cfg(test)]
            ActiveSink::Fake(state) => {
                state.lock().unwrap().chunks.push(pcm.to_vec());
                Ok(())
            }
        }
    }

    pub(crate) fn close(self) {
        #[cfg(test)]
        if let ActiveSink::Fake(state) = self {
            let mut st = state.lock().unwrap();
            if st.is_open {
                st.is_open = false;
                st.closes += 1;
            }
        }
    }
}

/* ---- Активная сессия (компьютер только один) ---- */

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KickReason {
    Replaced,
    KeyReset,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    pub connected: bool,
    pub playing: bool,
    pub computer: String,
    pub reserve_ms: u32,
}

struct ActiveSession {
    id: u64,
    computer: String,
    playing: bool,
    reserve_ms: u32,
    kick: Option<oneshot::Sender<KickReason>>,
}

struct HubInner {
    next_id: u64,
    active: Option<ActiveSession>,
    last_reserve_ms: u32,
}

pub struct Hub {
    inner: Mutex<HubInner>,
    pub playback_lock: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    test_sink: Mutex<Option<Arc<Mutex<TestSinkState>>>>,
    #[cfg(test)]
    test_read_timeout: Mutex<Option<Duration>>,
}

impl Hub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(HubInner {
                next_id: 1,
                active: None,
                last_reserve_ms: MIN_RESERVE_MS,
            }),
            playback_lock: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(test)]
            test_sink: Mutex::new(None),
            #[cfg(test)]
            test_read_timeout: Mutex::new(None),
        })
    }

    pub fn begin(self: &Arc<Self>, computer: String) -> (SessionGuard, oneshot::Receiver<KickReason>) {
        let (tx, rx) = oneshot::channel();
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1).max(1);
        if let Some(mut old) = inner.active.replace(ActiveSession {
            id,
            computer,
            playing: false,
            reserve_ms: MIN_RESERVE_MS,
            kick: Some(tx),
        }) && let Some(old_tx) = old.kick.take()
        {
            let _ = old_tx.send(KickReason::Replaced);
        }
        set_playing(false);
        (SessionGuard { hub: self.clone(), id }, rx)
    }

    pub fn kick_key_reset(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(mut old) = inner.active.take()
            && let Some(tx) = old.kick.take()
        {
            let _ = tx.send(KickReason::KeyReset);
        }
        set_playing(false);
    }

    pub fn update_status(&self, id: u64, playing: bool, reserve_ms: u32) {
        let mut inner = self.inner.lock().unwrap();
        inner.last_reserve_ms = reserve_ms;
        if let Some(active) = inner.active.as_mut()
            && active.id == id
        {
            active.playing = playing;
            active.reserve_ms = reserve_ms;
            set_playing(playing);
        }
    }

    pub fn status(&self) -> Status {
        let inner = self.inner.lock().unwrap();
        match &inner.active {
            Some(a) => Status {
                connected: true,
                playing: a.playing,
                computer: a.computer.clone(),
                reserve_ms: a.reserve_ms,
            },
            None => Status {
                connected: false,
                playing: false,
                computer: String::new(),
                reserve_ms: inner.last_reserve_ms,
            },
        }
    }

    pub(crate) fn open_sink(&self, data: &Path) -> Result<ActiveSink, String> {
        #[cfg(test)]
        if let Some(fake) = self.test_sink.lock().unwrap().clone() {
            let mut st = fake.lock().unwrap();
            st.is_open = true;
            st.opens += 1;
            return Ok(ActiveSink::Fake(fake.clone()));
        }
        RealSink::open(data).map(ActiveSink::Real)
    }

    pub(crate) fn read_timeout(&self) -> Duration {
        #[cfg(test)]
        if let Some(d) = *self.test_read_timeout.lock().unwrap() {
            return d;
        }
        READ_TIMEOUT
    }

    #[cfg(test)]
    pub(crate) fn set_test_sink(&self, state: Arc<Mutex<TestSinkState>>) {
        *self.test_sink.lock().unwrap() = Some(state);
    }

    #[cfg(test)]
    pub(crate) fn set_test_read_timeout(&self, timeout: Duration) {
        *self.test_read_timeout.lock().unwrap() = Some(timeout);
    }
}

pub struct SessionGuard {
    hub: Arc<Hub>,
    pub id: u64,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        let mut inner = self.hub.inner.lock().unwrap();
        if inner.active.as_ref().is_some_and(|a| a.id == self.id) {
            inner.active = None;
            set_playing(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm_frames(samples: &[[i16; 2]]) -> Vec<u8> {
        let mut out = Vec::with_capacity(samples.len() * FRAME_BYTES);
        for &[l, r] in samples {
            out.extend_from_slice(&l.to_le_bytes());
            out.extend_from_slice(&r.to_le_bytes());
        }
        out
    }

    fn tone_block(amp: i16, offset: usize) -> Vec<u8> {
        let frames: Vec<[i16; 2]> = (0..BLOCK_FRAMES)
            .map(|i| {
                let v = (((offset + i) as f32 * 0.1).sin() * amp as f32) as i16;
                [v, -v]
            })
            .collect();
        pcm_frames(&frames)
    }

    #[test]
    fn stamp_exe_appends_compact_json_len_and_magic() {
        let template = b"MZ-dummy-exe";
        let cfg = AppConfig {
            host: "192.168.2.42".into(),
            local: "yajarvis.local".into(),
            port: 8080,
            key: "abc123".into(),
            name: "Гостиная".into(),
        };
        let stamped = stamp_exe(template, &cfg).unwrap();
        assert!(stamped.starts_with(template));
        assert_eq!(&stamped[stamped.len() - 8..], MAGIC);
        let len = u32::from_le_bytes(stamped[stamped.len() - 12..stamped.len() - 8].try_into().unwrap()) as usize;
        let json_bytes = &stamped[stamped.len() - 12 - len..stamped.len() - 12];
        let text = std::str::from_utf8(json_bytes).unwrap();
        assert!(text.contains("\"host\":\"192.168.2.42\""));
        assert!(text.contains("\"key\":\"abc123\""));
        assert!(text.contains("\"port\":8080"));
        assert!(text.contains("\"name\":\"Гостиная\""));
        assert!(!text.contains(": "));
    }

    #[test]
    fn stamp_exe_rejects_oversized_config() {
        let cfg = AppConfig {
            host: "h".into(),
            local: "l".into(),
            port: 8080,
            key: "k".repeat(MAX_CONFIG_JSON),
            name: "n".into(),
        };
        assert!(stamp_exe(b"MZ", &cfg).is_err());
    }

    #[test]
    fn resolve_app_target_prefers_lan_ip_and_respects_https() {
        assert_eq!(
            resolve_app_target(Some("192.168.2.42:8088"), false, "yajarvis.local", 8080, Some("192.168.2.99")),
            ("192.168.2.42".into(), "yajarvis.local".into(), 8088)
        );
        assert_eq!(
            resolve_app_target(Some("speaker.example.com:443"), true, "max.local", 8080, Some("192.168.2.42")),
            ("192.168.2.42".into(), "max.local".into(), 8080)
        );
        assert_eq!(
            resolve_app_target(Some("max.local:8080"), false, "max.local", 8080, None),
            ("max.local".into(), "max.local".into(), 8080)
        );
        assert_eq!(
            resolve_app_target(None, false, "yajarvis.local", 8080, None),
            ("yajarvis.local".into(), "yajarvis.local".into(), 8080)
        );
    }

    #[test]
    fn frame_decoder_handles_splits_heartbeats_and_rejects_bad_align() {
        let mut dec = FrameDecoder::new();
        // Heartbeat (len 0) split across reads
        dec.push(&[0]);
        assert_eq!(dec.next().unwrap(), None);
        dec.push(&[0]);
        assert_eq!(dec.next().unwrap(), Some(Frame::Heartbeat));

        // 8-byte PCM split across reads
        let payload = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let mut raw = vec![8, 0];
        raw.extend_from_slice(&payload);
        dec.push(&raw[..5]);
        assert_eq!(dec.next().unwrap(), None);
        dec.push(&raw[5..]);
        assert_eq!(dec.next().unwrap(), Some(Frame::Pcm(payload)));
        assert_eq!(dec.next().unwrap(), None);

        // Misaligned length
        dec.push(&[3, 0, 1, 2, 3]);
        assert!(dec.next().is_err());
    }

    #[test]
    fn jitter_queue_reserves_grows_on_underrun_caps_and_shrinks_after_calm() {
        let mut q = JitterQueue::new();
        let mut out = Vec::new();
        assert_eq!(q.reserve_ms(), MIN_RESERVE_MS);

        // Prime with 20 ms (2 blocks)
        let b1 = tone_block(1000, 0);
        let b2 = tone_block(1000, BLOCK_FRAMES);
        q.push_pcm(&b1);
        assert!(q.pull_block(&mut out).audible == false);
        assert!(q.is_priming());
        q.push_pcm(&b2);
        let r = q.pull_block(&mut out);
        assert!(r.audible && !r.underrun && !r.close_sink);
        assert_eq!(out, b1); // bit-exact passthrough!
        let r = q.pull_block(&mut out);
        assert!(r.audible);
        assert_eq!(out, b2);

        // Queue now dry after audible audio -> underrun
        let r = q.pull_block(&mut out);
        assert!(r.underrun);
        // Next audible packet arrives quickly -> reserve grows by 15 ms (20 -> 35 ms)
        q.push_pcm(&b1);
        assert_eq!(q.reserve_ms(), 35);

        // Repeated underruns cap at 200 ms
        for _ in 0..20 {
            for _ in 0..25 {
                q.push_pcm(&b1);
            }
            while q.queue_len() > 0 {
                q.pull_block(&mut out);
            }
            let _ = q.pull_block(&mut out);
            q.push_pcm(&b1);
        }
        assert_eq!(q.reserve_ms(), MAX_RESERVE_MS);

        // 60 s of calm playing shrinks reserve by 10 ms (200 -> 190 ms)
        let mut q2 = JitterQueue::new();
        q2.reserve_ms = 50;
        for i in 0..6 {
            q2.push_pcm(&tone_block(500, i * BLOCK_FRAMES));
        }
        for i in 0..CALM_BLOCKS {
            let r = q2.pull_block(&mut out);
            assert!(!r.underrun);
            q2.push_pcm(&tone_block(500, (i as usize + 6) * BLOCK_FRAMES));
        }
        assert_eq!(q2.reserve_ms(), 40);
    }

    #[test]
    fn jitter_queue_clean_silence_does_not_grow_reserve_and_closes_sink_at_500ms() {
        let mut q = JitterQueue::new();
        let mut out = Vec::new();
        let silence = vec![0u8; BLOCK_BYTES];
        q.push_pcm(&tone_block(800, 0));
        q.push_pcm(&tone_block(800, BLOCK_FRAMES));
        q.pull_block(&mut out);
        q.pull_block(&mut out);
        // Trailing silence before PC stops
        q.push_pcm(&silence);
        q.push_pcm(&silence);
        q.pull_block(&mut out);
        q.pull_block(&mut out);
        // Now dry after silence -> NOT an underrun
        let r = q.pull_block(&mut out);
        assert!(!r.underrun);
        let mut closed = false;
        for _ in 0..IDLE_SILENCE_BLOCKS {
            if q.pull_block(&mut out).close_sink {
                closed = true;
                break;
            }
        }
        assert!(closed);
        q.push_pcm(&tone_block(800, 0));
        assert_eq!(q.reserve_ms(), MIN_RESERVE_MS);
    }

    #[test]
    fn jitter_queue_drift_control_stays_within_limit_and_trims_excess_smoothly() {
        let mut q = JitterQueue::new();
        let mut out = Vec::new();
        // Fast PC clock: 481 frames per 10 ms (+0.208%)
        for tick in 0..2500 {
            let chunk: Vec<[i16; 2]> = (0..481)
                .map(|i| {
                    let v = (((tick * 481 + i) as f32 * 0.05).sin() * 10_000.0) as i16;
                    [v, v]
                })
                .collect();
            q.push_pcm(&pcm_frames(&chunk));
            let _ = q.pull_block(&mut out);
            assert!((q.rate() - 1.0).abs() <= MAX_DRIFT + 1e-12);
        }
        assert!(q.queue_len() < q.reserve_frames() + TRIM_EXCESS_FRAMES);

        // Sudden backlog > 120 ms over reserve -> trimmed with crossfade
        let mut q2 = JitterQueue::new();
        let big = vec![[10_000i16, 10_000i16]; 8000];
        q2.push_pcm(&pcm_frames(&big));
        assert_eq!(q2.queue_len(), q2.reserve_frames());

        // Crossfade blends old front (0) into new front (20_000)
        let mut q3 = JitterQueue::new();
        let mut burst = vec![[0i16, 0i16]; 200];
        burst.extend(std::iter::repeat_n([20_000i16, 20_000i16], 7000));
        q3.push_pcm(&pcm_frames(&burst));
        assert_eq!(q3.queue_len(), q3.reserve_frames());
        let first = q3.queue[0][0];
        assert!(first > 0 && first < 20_000, "expected crossfaded splice, got {first}");
    }

    #[test]
    fn gain_ramp_is_bit_exact_at_one_and_smooth_on_duck_and_mute() {
        let mut ramp = GainRamp::new();
        let orig = tone_block(12_000, 0);
        let mut buf = orig.clone();
        ramp.apply(&mut buf, target_gain(false, false));
        assert_eq!(buf, orig);

        // Duck down smoothly over multiple blocks
        let mut prev = 1.0f32;
        for _ in 0..30 {
            let mut b = orig.clone();
            ramp.apply(&mut b, target_gain(false, true));
            assert!(ramp.current() <= prev);
            prev = ramp.current();
        }
        assert!((ramp.current() - DUCK_GAIN).abs() < 1e-4);

        // Mute to zero
        for _ in 0..10 {
            let mut b = orig.clone();
            ramp.apply(&mut b, target_gain(true, false));
        }
        assert!(ramp.is_zero());
        let mut silenced = orig.clone();
        ramp.apply(&mut silenced, 0.0);
        assert!(silenced.iter().all(|&b| b == 0));

        // Restore smoothly back to 1.0
        for _ in 0..40 {
            let mut b = orig.clone();
            ramp.apply(&mut b, target_gain(false, false));
        }
        assert_eq!(ramp.current(), 1.0);
    }

    #[test]
    fn priority_arbitrator_last_started_wins() {
        let t0 = Instant::now();
        let mut arb = PriorityArbitrator::new();

        // 1. Speaker music already playing -> PC starts -> pauses speaker music
        let d = arb.step(t0, true, true);
        assert_eq!(d, PriorityDecision { pause_speaker_music: true, mute_pc: false });

        // 2. While settling, speaker music still true -> does not yield immediately
        let d = arb.step(t0 + Duration::from_millis(500), true, true);
        assert_eq!(d, PriorityDecision { pause_speaker_music: false, mute_pc: false });

        // Music stops after pause_all completes
        let d = arb.step(t0 + Duration::from_millis(600), true, false);
        assert_eq!(d, PriorityDecision { pause_speaker_music: false, mute_pc: false });

        // 3. PC playing, user starts speaker music -> PC yields
        let t1 = t0 + Duration::from_secs(5);
        let d = arb.step(t1, true, true);
        assert_eq!(d, PriorityDecision { pause_speaker_music: false, mute_pc: true });

        // 4. Short 2 s PC gap -> still yields to speaker music
        let d = arb.step(t1 + Duration::from_secs(2), true, true);
        assert_eq!(d, PriorityDecision { pause_speaker_music: false, mute_pc: true });

        // 5. PC quiet for 12 s then plays again -> PC takes priority back
        let d = arb.step(t1 + Duration::from_secs(15), true, true);
        assert_eq!(d, PriorityDecision { pause_speaker_music: true, mute_pc: false });

        // Speaker music stops -> PC unmutes
        let d = arb.step(t1 + Duration::from_secs(18), true, false);
        assert_eq!(d, PriorityDecision { pause_speaker_music: false, mute_pc: false });
    }
}

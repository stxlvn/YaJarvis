//! Шёпот: голосовые связки молчат, поэтому в речи почти нет звонких отрезков с высотой тона.
//! Громкость ни о чём не говорит: обычный голос из дальней комнаты бывает тише шёпота рядом.
//! Отвечать шёпотом голосовые модели не умеют, поэтому готовый голос в шёпот превращает сама колонка.
use crate::audio::MIC_RATE;
use std::{collections::VecDeque, time::{Duration, Instant}};

/// Тон ищем на 8 кГц: выше 400 Гц голос не бывает, а считать вчетверо меньше.
const RATE: usize = MIC_RATE as usize / 2;
const HOP: usize = RATE / 50;
const FRAME: usize = HOP * 2;
/// 75–400 Гц.
const LAGS: std::ops::Range<usize> = RATE / 400..RATE / 75;
/// Помним последние 5 с речи.
const KEEP: usize = 250;
/// Короче 0,25 с речи не судим.
const ENOUGH: usize = 12;
/// Звонких отрезков у голоса больше 60%, у шёпота меньше 12%.
const VOICED: f32 = 0.5;
const WHISPER_SHARE: f32 = 0.25;
/// Разговор уже идёт шёпотом: шорох или гул в комнате его не прерывает.
const STILL_WHISPER_SHARE: f32 = 0.4;

/// Насколько кадр похож сам на себя через период голоса: 0 — шум, 1 — чистый тон.
fn pitch(frame: &[f32]) -> f32 {
    LAGS.map(|lag| {
        let (mut ab, mut aa, mut bb) = (0f32, 0f32, 0f32);
        for (a, b) in frame.iter().zip(&frame[lag..]) {
            ab += a * b;
            aa += a * a;
            bb += b * b;
        }
        ab / (aa * bb).sqrt().max(1.0)
    })
    .fold(0.0, f32::max)
}

/// Слушает речь человека по кускам с микрофона.
#[derive(Default)]
pub struct Meter {
    rest: Vec<f32>,
    odd: Option<i16>,
    /// Срез гула ниже 65 Гц: прошлый вход и выход.
    hum: (f32, f32),
    /// Громкость и звонкость кадров.
    frames: VecDeque<(f32, f32)>,
}

impl Meter {
    pub fn feed(&mut self, pcm: &[i16]) {
        for &v in pcm {
            let Some(a) = self.odd.take() else { self.odd = Some(v); continue };
            let x = (f32::from(a) + f32::from(v)) / 2.0;
            let y = x - self.hum.0 + 0.95 * self.hum.1;
            self.hum = (x, y);
            self.rest.push(y);
            if self.rest.len() == FRAME {
                let level = (self.rest.iter().map(|v| v * v).sum::<f32>() / FRAME as f32).sqrt();
                if self.frames.len() == KEEP {
                    self.frames.pop_front();
                }
                self.frames.push_back((level, pitch(&self.rest)));
                self.rest.drain(..HOP);
            }
        }
    }

    /// Шепчет ли человек, если до этого разговор шёл шёпотом (`already`) или голосом; `None` — речи пока мало.
    pub fn whispering(&self, already: bool) -> Option<bool> {
        let limit = if already { STILL_WHISPER_SHARE } else { WHISPER_SHARE };
        self.voiced().map(|share| share < limit)
    }

    /// Доля звонких отрезков в речи.
    fn voiced(&self) -> Option<f32> {
        let mut levels: Vec<f32> = self.frames.iter().map(|f| f.0).collect();
        levels.sort_by(f32::total_cmp);
        let (floor, loud) = (levels.get(levels.len() / 10)?, levels.get(levels.len() * 9 / 10)?);
        let speech = (floor * 2.2).max(loud * 0.25).max(12.0);
        let (said, voiced) = self.frames.iter().filter(|f| f.0 >= speech)
            .fold((0usize, 0usize), |(n, v), f| (n + 1, v + usize::from(f.1 > VOICED)));
        (said >= ENOUGH).then(|| voiced as f32 / said as f32)
    }
}

/// Гауссов шум со средним квадратом 1 (сумма 12 равномерных чисел).
fn noise(seed: &mut u64) -> f64 {
    let mut sum = 0.0;
    for _ in 0..3 {
        // xorshift: четыре числа по 16 бит за шаг.
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        sum += (0..4).map(|i| (*seed >> (i * 16) & 0xffff) as f64 / 65536.0).sum::<f64>();
    }
    sum - 6.0
}

/// Превращает голос в шёпот. Звонкие звуки собираются заново: та же форма рта (спектральная огибающая),
/// но вместо связок — дыхание. Глухие согласные остаются своими, поэтому шёпот звучит живо.
pub struct Voice {
    rate: usize,
    size: usize,
    window: Vec<f64>,
    /// Дыхание ровное, а у связок спад к верхам и гул внизу: поправка по частотам.
    color: Vec<f64>,
    /// Глухим звукам — только срез гула.
    clear: Vec<f64>,
    voice: Vec<f64>,
    breath: Vec<f64>,
    seed: u64,
    /// Сглаженная огибающая: рот двигается плавно.
    shape: Vec<f64>,
    voiced: f64,
    sum: Vec<f64>,
    ready: VecDeque<f64>,
}

impl Voice {
    /// Тише обычного ответа примерно на 15 дБ на слух.
    const LEVEL: f64 = 0.13;
    /// Наклон спектра, дБ на октаву, и частота, ниже которой гула быть не должно.
    const TILT: f64 = 6.0;
    const LOW: f64 = 500.0;
    /// Без связок рот открыт чуть шире: первая форманта выше.
    const OPEN: f64 = 1.06;

    pub fn new(rate: usize) -> Self {
        let size = (rate / 32).next_power_of_two().max(256);
        let freq = |k: usize| (k * rate) as f64 / size as f64;
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        Self {
            rate,
            size,
            window: (0..size).map(|i| (std::f64::consts::PI * (i as f64 + 0.5) / size as f64).sin()).collect(),
            color: (0..=size / 2).map(|k| {
                let f = freq(k).max(60.0);
                let db = Self::TILT * (f.clamp(100.0, 3500.0) / 1000.0).log2() - 10.0 * (1.0 + (Self::LOW / f).powi(4)).log10();
                10f64.powf(db / 20.0)
            }).collect(),
            clear: (0..=size / 2).map(|k| 0.8 * (freq(k) / (Self::LOW * 0.6)).powi(2).min(1.0)).collect(),
            voice: vec![0.0; size],
            breath: (0..size).map(|_| noise(&mut seed)).collect(),
            seed,
            shape: Vec::new(),
            voiced: 0.0,
            sum: vec![0.0; size],
            ready: VecDeque::new(),
        }
    }

    /// Отдаёт столько же отсчётов, сколько получил, с задержкой около 40 мс.
    pub fn run(&mut self, pcm: &mut [i16]) {
        for v in pcm {
            self.voice.push(f64::from(*v));
            if self.voice.len() == self.size + self.size / 4 {
                self.step();
            }
            *v = self.ready.pop_front().unwrap_or(0.0).clamp(-32768.0, 32767.0) as i16;
        }
    }

    fn step(&mut self) {
        let (size, hop) = (self.size, self.size / 4);
        self.voice.drain(..hop);
        self.breath.drain(..hop);
        for _ in 0..hop {
            self.breath.push(noise(&mut self.seed));
        }
        let voiced = self.voiced_now();
        self.voiced += (voiced - self.voiced) * if voiced < self.voiced { 0.4 } else { 0.7 };

        // Два вещественных сигнала одним преобразованием: голос и дыхание.
        let mut re: Vec<f64> = self.voice.iter().zip(&self.window).map(|(v, w)| v * w).collect();
        let mut im: Vec<f64> = self.breath.iter().zip(&self.window).map(|(v, w)| v * w).collect();
        jarvis_dsp::fft(&mut re, &mut im);
        let bins = size / 2 + 1;
        let split = |k: usize| {
            let m = (size - k) % size;
            (((re[k] + re[m]) / 2.0, (im[k] - im[m]) / 2.0), ((im[k] + im[m]) / 2.0, (re[m] - re[k]) / 2.0))
        };
        let power: Vec<f64> = (0..bins).map(|k| split(k).0).map(|(a, b)| a * a + b * b).collect();
        let wide = self.smooth(&self.smooth(&power));
        let hz = self.rate as f64 / size as f64;
        for k in 0..bins {
            let from = if k as f64 * hz < 1500.0 { k as f64 / Self::OPEN } else { k as f64 };
            let (i, part) = (from as usize, from.fract());
            let now = wide[i] * (1.0 - part) + wide[(i + 1).min(bins - 1)] * part;
            match self.shape.get_mut(k) {
                Some(was) => *was = 0.45 * *was + 0.55 * now,
                None => self.shape.push(now),
            }
        }
        // Окно в сумме квадратов даёт size / 2.
        let unit = (size as f64 / 2.0).sqrt();
        let (whisper, own) = (self.voiced.sqrt() / unit, (1.0 - self.voiced).sqrt());
        let (mut yr, mut yi) = (vec![0.0; size], vec![0.0; size]);
        for k in 0..bins {
            let ((vr, vi), (br, bi)) = split(k);
            let (w, o) = (whisper * self.shape[k].sqrt() * self.color[k], own * self.clear[k]);
            // Обратное преобразование через прямое: сопряжённый спектр.
            (yr[k], yi[k]) = (br * w + vr * o, -(bi * w + vi * o));
            let m = (size - k) % size;
            if m != k {
                (yr[m], yi[m]) = (yr[k], -yi[k]);
            }
        }
        yi[0] = 0.0;
        yi[size / 2] = 0.0;
        jarvis_dsp::fft(&mut yr, &mut yi);
        for ((sum, y), w) in self.sum.iter_mut().zip(&yr).zip(&self.window) {
            *sum += y * w / size as f64 / 2.0 * Self::LEVEL;
        }
        self.ready.extend(self.sum.drain(..hop));
        self.sum.resize(size, 0.0);
    }

    /// Средняя мощность в полосе шире расстояния между гармониками голоса: 260 Гц внизу, больше вверху.
    fn smooth(&self, power: &[f64]) -> Vec<f64> {
        let hz = self.rate as f64 / self.size as f64;
        let mut total = vec![0.0];
        for p in power {
            total.push(total[total.len() - 1] + p);
        }
        (0..power.len()).map(|k| {
            let half = (((260.0 + 0.1 * k as f64 * hz) / 2.0 / hz) as usize).max(1);
            let (a, b) = (k.saturating_sub(half), (k + half + 1).min(power.len()));
            (total[b] - total[a]) / (b - a) as f64
        }).collect()
    }

    /// Работают ли связки в этом кадре: 0 — глухой звук, 1 — гласная.
    fn voiced_now(&self) -> f64 {
        let (mut x, mut y) = (0.0, 0.0);
        let frame: Vec<f32> = self.voice.chunks_exact((self.rate / RATE).max(1)).map(|c| {
            let v = c.iter().sum::<f64>() / c.len() as f64;
            y = v - x + 0.95 * y;
            x = v;
            y as f32
        }).collect();
        let t = ((f64::from(pitch(&frame)) - 0.35) / 0.25).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// Имя в конце записи сказали шёпотом.
pub fn whispered(clip: &[i16]) -> bool {
    let mut meter = Meter::default();
    meter.feed(&clip[clip.len().saturating_sub(MIC_RATE as usize * 3 / 2)..]);
    meter.whispering(false) == Some(true)
}

/// Имя шёпотом: модель слова училась на голосе и уверена в нём меньше. Порог для шёпота свой, но
/// только если в записи действительно шёпот.
#[derive(Default)]
pub struct Name {
    checked: Option<Instant>,
    /// Лучшая уверенность попытки, которая до порога не дошла.
    miss: Option<(Instant, f32)>,
}

impl Name {
    /// Обычный голос вдалеке, шум воды и шипение до такой уверенности не доходят.
    const ENOUGH: f32 = 0.4;
    const WORTH: f32 = 0.2;

    /// Пора проверить запись: уверенности для шёпота хватает. Не чаще раза в 100 мс.
    pub fn heard(&mut self, now: Instant, prob: f32) -> bool {
        if prob < Self::ENOUGH || self.checked.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_millis(100)) {
            return false;
        }
        self.checked = Some(now);
        true
    }

    /// Попытка кончилась, а слово не сработало: сколько уверенности набралось.
    pub fn missed(&mut self, now: Instant, prob: f32, woke: bool) -> Option<f32> {
        if woke {
            self.miss = None;
            return None;
        }
        if prob >= Self::WORTH && self.miss.is_none_or(|(_, best)| prob > best) {
            self.miss = Some((self.miss.map_or(now, |(at, _)| at), prob));
        }
        let (at, best) = self.miss?;
        (now.saturating_duration_since(at) >= Duration::from_millis(600) && prob < Self::WORTH).then(|| {
            self.miss = None;
            best
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: usize = MIC_RATE as usize;

    fn hiss(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        ((*seed >> 16) as i32 % 2001 - 1000) as f32 / 1000.0
    }

    /// Слоги по 0,2 с через 0,1 с: `voice` — гласные с тоном 130 Гц, иначе шипение той же громкости.
    fn speech(voice: bool, level: f32, room: f32) -> Vec<i16> {
        let mut seed = 5;
        (0..SECOND * 3 / 2).map(|i| {
            let on = i > SECOND / 2 && i % (SECOND * 3 / 10) < SECOND / 5;
            let t = i as f32 / SECOND as f32 * std::f32::consts::TAU * 130.0;
            let tone = (1..12).map(|k| (t * k as f32).sin() / k as f32).sum::<f32>();
            let sound = if voice { tone } else { hiss(&mut seed) };
            (if on { sound * level } else { 0.0 } + hiss(&mut seed) * room) as i16
        }).collect()
    }

    #[test]
    fn whisper_is_told_by_the_missing_tone_not_by_loudness() {
        assert!(whispered(&speech(false, 1200.0, 20.0)));
        assert!(whispered(&speech(false, 300.0, 20.0)));
        assert!(!whispered(&speech(true, 1200.0, 20.0)));
        assert!(!whispered(&speech(true, 150.0, 20.0)), "тихий голос — не шёпот");
    }

    #[test]
    fn silence_and_a_click_are_not_whisper() {
        assert!(!whispered(&[]));
        assert!(!whispered(&vec![0; SECOND * 3]));
        assert!(!whispered(&speech(false, 0.0, 5.0)));
        let mut click = speech(false, 0.0, 5.0);
        click[SECOND..SECOND + 800].fill(9000);
        assert_eq!({ let mut m = Meter::default(); m.feed(&click); m.whispering(false) }, None);
    }

    #[test]
    fn chunk_size_does_not_matter() {
        let clip = speech(true, 800.0, 20.0);
        let (mut whole, mut parts) = (Meter::default(), Meter::default());
        whole.feed(&clip);
        clip.chunks(333).for_each(|c| parts.feed(c));
        assert_eq!(whole.frames, parts.frames);
        assert_eq!(whole.whispering(false), Some(false));
        assert_eq!(whole.whispering(true), Some(false), "заговорили в голос — отвечаем в голос");
        for _ in 0..10 { whole.feed(&clip); }
        assert_eq!(whole.frames.len(), KEEP);
    }

    #[test]
    fn voice_becomes_a_quiet_whisper_of_the_same_length() {
        let rms = |x: &[i16]| (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
        let said = speech(true, 9000.0, 0.0);
        assert!(!whispered(&said));
        let (mut whole, mut parts) = (said.clone(), said.clone());
        Voice::new(SECOND).run(&mut whole);
        let mut voice = Voice::new(SECOND);
        parts.chunks_mut(333).for_each(|c| voice.run(c));
        assert_eq!(whole, parts, "размер кусков не важен");
        assert!(whispered(&whole), "связок больше не слышно");
        let quieter = 20.0 * (rms(&said) / rms(&whole)).log10();
        assert!((8.0..40.0).contains(&quieter), "{quieter}");
        // Пауза остаётся паузой.
        assert!(rms(&whole[..SECOND / 2 - 400]) < 1.0);
    }

    #[test]
    fn hissing_sounds_stay_as_they_were() {
        let said = speech(false, 9000.0, 0.0);
        let mut out = said.clone();
        Voice::new(SECOND).run(&mut out);
        let delay = 511; // окно без одного отсчёта
        let (a, b): (Vec<f64>, Vec<f64>) = said.iter().zip(&out[delay..]).map(|(&a, &b)| (f64::from(a), f64::from(b))).unzip();
        let dot = |x: &[f64], y: &[f64]| x.iter().zip(y).map(|(p, q)| p * q).sum::<f64>();
        let same = dot(&a, &b) / (dot(&a, &a) * dot(&b, &b)).sqrt();
        assert!(same > 0.8, "{same}");
    }

    #[test]
    fn whispered_name_has_its_own_threshold() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let mut name = Name::default();
        assert!(!name.heard(t, 0.39));
        assert!(name.heard(t, 0.45));
        assert!(!name.heard(t + ms(50), 0.6), "запись проверяем не на каждом кадре");
        assert!(name.heard(t + ms(100), 0.6));
    }

    #[test]
    fn a_missed_name_is_reported_once_after_it_ends() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let mut name = Name::default();
        assert_eq!(name.missed(t, 0.1, false), None);
        assert_eq!(name.missed(t + ms(20), 0.25, false), None);
        assert_eq!(name.missed(t + ms(100), 0.35, false), None);
        assert_eq!(name.missed(t + ms(700), 0.05, false), Some(0.35));
        assert_eq!(name.missed(t + ms(800), 0.05, false), None);
        name.missed(t + ms(900), 0.3, false);
        assert_eq!(name.missed(t + ms(1000), 0.9, true), None);
        assert_eq!(name.missed(t + ms(1700), 0.0, false), None);
    }
}

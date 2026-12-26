//! Шёпот: голосовые связки молчат, поэтому в речи почти нет звонких отрезков с высотой тона.
//! Громкость ни о чём не говорит: обычный голос из дальней комнаты бывает тише шёпота рядом.
use crate::audio::MIC_RATE;
use std::{collections::VecDeque, time::{Duration, Instant}};

/// Ответ на шёпот вдвое тише обычного.
pub const GAIN: f64 = 0.5;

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

    /// Шепчет ли человек; `None` — речи пока мало.
    pub fn whispering(&self) -> Option<bool> {
        let mut levels: Vec<f32> = self.frames.iter().map(|f| f.0).collect();
        levels.sort_by(f32::total_cmp);
        let (floor, loud) = (levels.get(levels.len() / 10)?, levels.get(levels.len() * 9 / 10)?);
        let speech = (floor * 2.2).max(loud * 0.25).max(12.0);
        let (said, voiced) = self.frames.iter().filter(|f| f.0 >= speech)
            .fold((0usize, 0usize), |(n, v), f| (n + 1, v + usize::from(f.1 > VOICED)));
        (said >= ENOUGH).then(|| (voiced as f32) < said as f32 * WHISPER_SHARE)
    }
}

/// Имя в конце записи сказали шёпотом.
pub fn whispered(clip: &[i16]) -> bool {
    let mut meter = Meter::default();
    meter.feed(&clip[clip.len().saturating_sub(MIC_RATE as usize * 3 / 2)..]);
    meter.whispering() == Some(true)
}

/// Имя шёпотом модель слова слышит хуже: по этим записям видно, сколько не хватило до порога.
#[derive(Default)]
pub struct Miss {
    peak: Option<(Instant, f32)>,
}

impl Miss {
    const WORTH: f32 = 0.2;

    /// Пик уверенности, после которого слово так и не сработало.
    pub fn observe(&mut self, now: Instant, prob: f32, woke: bool) -> Option<f32> {
        if woke {
            self.peak = None;
            return None;
        }
        if prob >= Self::WORTH && self.peak.is_none_or(|(_, best)| prob > best) {
            self.peak = Some((self.peak.map_or(now, |(at, _)| at), prob));
        }
        let (at, best) = self.peak?;
        (now.saturating_duration_since(at) >= Duration::from_millis(600) && prob < Self::WORTH).then(|| {
            self.peak = None;
            best
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: usize = MIC_RATE as usize;

    fn noise(seed: &mut u32) -> f32 {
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
            let sound = if voice { tone } else { noise(&mut seed) };
            (if on { sound * level } else { 0.0 } + noise(&mut seed) * room) as i16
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
        assert_eq!({ let mut m = Meter::default(); m.feed(&click); m.whispering() }, None);
    }

    #[test]
    fn chunk_size_does_not_matter() {
        let clip = speech(true, 800.0, 20.0);
        let (mut whole, mut parts) = (Meter::default(), Meter::default());
        whole.feed(&clip);
        clip.chunks(333).for_each(|c| parts.feed(c));
        assert_eq!(whole.frames, parts.frames);
        assert_eq!(whole.whispering(), Some(false));
        for _ in 0..10 { whole.feed(&clip); }
        assert_eq!(whole.frames.len(), KEEP);
    }

    #[test]
    fn a_missed_name_is_reported_once_after_it_ends() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let mut miss = Miss::default();
        assert_eq!(miss.observe(t, 0.1, false), None);
        assert_eq!(miss.observe(t + ms(20), 0.3, false), None);
        assert_eq!(miss.observe(t + ms(100), 0.45, false), None);
        assert_eq!(miss.observe(t + ms(700), 0.05, false), Some(0.45));
        assert_eq!(miss.observe(t + ms(800), 0.05, false), None);
        miss.observe(t + ms(900), 0.4, false);
        assert_eq!(miss.observe(t + ms(1000), 0.9, true), None);
        assert_eq!(miss.observe(t + ms(1700), 0.0, false), None);
    }
}

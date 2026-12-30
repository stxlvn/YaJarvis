//! Экран (25×16, `/dev/graphics/fb4`) и RGB-кольцо (24×1, `/dev/graphics/fb5`)
//! Яндекс Станции Макс.
//!
//! Работаем напрямую через `mmap` и `ioctl`, не трогая процессы Алисы.
//!
//! Алиса раз в секунду рисует часы, даже когда они не изменились, и каждый показ держится на стекле целый
//! кадр. Поэтому не перебиваем её: в памяти экрана помещаются две страницы. Она рисует на первой, мы на
//! второй, а драйвер показывает ту, что выбрали последней. Её запись сбрасывает выбор только для
//! следующего показа, и наш кадр успевает вернуть его за 17 мс.
//!
//! Когда меняют громкость, прошивка показывает число и плавно его двигает, по полсотни кадров в секунду.
//! На это время глаза уступают ей экран и кольцо, а с часами открываются снова.

#[path = "led_max_face.rs"]
pub(super) mod face;

use super::Mode;
use crate::led_face::Expression;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const SCREEN_BYTES: usize = face::SCREEN_BYTES;
const RING_BYTES: usize = face::RING * 3;
const ENTER_FADE_S: f64 = 0.10;
const EXIT_FADE_S: f64 = 0.32;
/// Экран показывает 60 кадров в секунду, кадр уходит в него за 1,3 мс.
const FRAME: Duration = Duration::from_micros(16_667);
/// Столько разных чужих кадров подряд, и между соседними не дольше этого: прошивка рисует не часы.
const THEIR_FRAMES: u32 = 3;
const THEIR_PACE: Duration = Duration::from_millis(300);
/// Чужая картинка замерла, а прежних часов нет: сменилась минута.
const THEIR_REST: Duration = Duration::from_millis(1500);

#[cfg(target_os = "linux")]
const FBIOGET_VSCREENINFO: libc::Ioctl = 0x4600;
#[cfg(target_os = "linux")]
const FBIOPUT_VSCREENINFO: libc::Ioctl = 0x4601;
#[cfg(target_os = "linux")]
const FBIOGET_FSCREENINFO: libc::Ioctl = 0x4602;
#[cfg(target_os = "linux")]
const FBIOPAN_DISPLAY: libc::Ioctl = 0x4606;
/// Номера полей `fb_var_screeninfo`: высота, высота всей памяти, сдвиг показа, когда применить.
#[cfg(any(target_os = "linux", test))]
const YRES: usize = 1;
#[cfg(any(target_os = "linux", test))]
const YRES_VIRTUAL: usize = 3;
#[cfg(any(target_os = "linux", test))]
const YOFFSET: usize = 5;
#[cfg(any(target_os = "linux", test))]
const ACTIVATE: usize = 21;
/// Показать, даже если настройки те же.
#[cfg(target_os = "linux")]
const FORCE: u32 = 128;

/// Кольцо обновляем не чаще: быстрее его шина не успевает.
const RING_FRAME: Duration = Duration::from_millis(25);
/// Столько подряд нулей на кольце после чужой анимации, прежде чем вернуть его себе.
const RING_RESUME_QUIET: Duration = Duration::from_millis(500);

/// Медленный вывод в своём потоке. Кадр уже лежит в памяти кольца, но драйвер раздаёт его огонькам по i2c
/// 72 записями, до 14 мс, и всё это время ждали бы и рисование, и микрофон.
struct Pusher {
    ask: std::sync::mpsc::SyncSender<()>,
}

impl Pusher {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn new(every: Duration, mut push: impl FnMut() + Send + 'static) -> Option<Self> {
        let (ask, asked) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("led-ring".into())
            .stack_size(64 * 1024)
            .spawn(move || {
                while asked.recv().is_ok() {
                    let at = Instant::now();
                    push();
                    std::thread::sleep(every.saturating_sub(at.elapsed()));
                }
            })
            .ok()?;
        Some(Self { ask })
    }

    /// Просьба уже ждёт — новая не нужна: вывод берёт из памяти последний кадр.
    fn ask(&self) {
        let _ = self.ask.try_send(());
    }
}

struct Fb {
    /// Кольцо выводит отдельный поток.
    pusher: Option<Pusher>,
    #[cfg(target_os = "linux")]
    fd: libc::c_int,
    #[cfg(target_os = "linux")]
    ptr: *mut u8,
    #[cfg(target_os = "linux")]
    info: [u32; 40],
    #[cfg(not(target_os = "linux"))]
    path: std::path::PathBuf,
    len: usize,
    channels: [usize; 3],
    /// Есть вторая страница: рисуем на ней, а прошивка на первой.
    pages: bool,
    /// На стекле наша страница.
    ours: bool,
    /// Что рисует прошивка.
    original: Vec<u8>,
    last: Vec<u8>,
    active: bool,
    yielded: bool,
    yielded_quiet_since: Option<Instant>,
    errors: u64,
    /// Когда прошивка последний раз нарисовала часы поверх нашего кадра.
    clock_at: Option<Instant>,
    /// Часы, какими они были до чужих кадров, и сколько таких кадров пришло подряд.
    clock: Vec<u8>,
    foreign: u32,
    /// Экран занят прошивкой: когда её картинка менялась в последний раз.
    theirs: Option<Instant>,
}

/// Строки экрана, на которых что-то горит.
fn lit_rows(frame: &[u8]) -> Option<(usize, usize)> {
    let mut rows = frame.chunks(face::W * 3).enumerate().filter(|(_, row)| row.iter().any(|v| *v > 0)).map(|(y, _)| y);
    let first = rows.next()?;
    Some((first, rows.next_back().unwrap_or(first)))
}

#[cfg(target_os = "linux")]
unsafe impl Send for Fb {}

impl Fb {
    #[cfg(target_os = "linux")]
    fn open(dev: &Path, len: usize, default_channels: [usize; 3]) -> Option<Self> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let cpath = CString::new(dev.as_os_str().as_bytes()).ok()?;
        let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let mut info = [0u32; 40];
        // В проверках вместо экрана обычный файл: память у него есть, а спросить настройки нельзя.
        if unsafe { libc::ioctl(fd, FBIOGET_VSCREENINFO, info.as_mut_ptr()) } != 0 && !cfg!(test) {
            unsafe { libc::close(fd) };
            return None;
        }
        // Прошлый запуск мог оборваться на нашей странице.
        info[YRES_VIRTUAL] = info[YRES];
        info[YOFFSET] = 0;
        info[ACTIVATE] = 0;
        let channels = parse_channels(&info, default_channels);
        let pages = has_pages(fd, info[YRES], len);
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                if pages { 2 * len } else { len },
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            unsafe { libc::close(fd) };
            return None;
        }
        let fb = Self {
            pusher: None,
            fd,
            ptr: ptr.cast(),
            info,
            len,
            channels,
            pages,
            ours: false,
            original: vec![0u8; len],
            last: vec![0u8; len],
            active: false,
            yielded: false,
            yielded_quiet_since: None,
            errors: 0,
            clock_at: None,
            clock: Vec::new(),
            foreign: 0,
            theirs: None,
        };
        Some(fb)
    }

    #[cfg(not(target_os = "linux"))]
    fn open(dev: &Path, len: usize, default_channels: [usize; 3]) -> Option<Self> {
        let meta = fs::metadata(dev).ok()?;
        if meta.len() < len as u64 {
            return None;
        }
        Some(Self {
            pusher: None,
            path: dev.to_path_buf(),
            len,
            channels: default_channels,
            pages: page_two(dev).exists(),
            ours: false,
            original: vec![0u8; len],
            last: vec![0u8; len],
            active: false,
            yielded: false,
            yielded_quiet_since: None,
            errors: 0,
            clock_at: None,
            clock: Vec::new(),
            foreign: 0,
            theirs: None,
        })
    }

    /// Что нарисовано на первой странице: с двумя страницами это всегда рисунок прошивки.
    fn read_into(&mut self, dst: &mut [u8]) -> bool {
        #[cfg(target_os = "linux")]
        unsafe {
            std::ptr::copy_nonoverlapping(self.ptr, dst.as_mut_ptr(), self.len);
            true
        }
        #[cfg(not(target_os = "linux"))]
        {
            match fs::read(&self.path) {
                Ok(data) if data.len() >= self.len => {
                    dst.copy_from_slice(&data[..self.len]);
                    true
                }
                _ => {
                    self.errors += 1;
                    false
                }
            }
        }
    }

    /// Кладёт кадр на стекло.
    fn submit(&mut self, next: &[u8]) -> bool {
        self.last.copy_from_slice(next);
        self.ours = self.pages;
        #[cfg(target_os = "linux")]
        let shown = unsafe {
            let page = if self.pages { self.ptr.add(self.len) } else { self.ptr };
            if !self.pages && std::slice::from_raw_parts(page, self.len) == next {
                return true;
            }
            std::ptr::copy_nonoverlapping(next.as_ptr(), page, self.len);
            if self.pages {
                let mut info = self.info;
                info[YRES_VIRTUAL] = 2 * info[YRES];
                info[YOFFSET] = info[YRES];
                info[ACTIVATE] = FORCE;
                libc::ioctl(self.fd, FBIOPUT_VSCREENINFO, info.as_mut_ptr()) == 0
            } else if let Some(pusher) = &self.pusher {
                pusher.ask();
                true
            } else {
                libc::ioctl(self.fd, FBIOPAN_DISPLAY, self.info.as_mut_ptr()) == 0
            }
        };
        #[cfg(not(target_os = "linux"))]
        let shown = fs::write(if self.pages { page_two(&self.path) } else { self.path.clone() }, next).is_ok();
        self.errors += u64::from(!shown);
        shown
    }

    /// Дальше кадры выводит отдельный поток.
    #[cfg(target_os = "linux")]
    fn push_apart(&mut self) {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let fd = unsafe { libc::fcntl(self.fd, libc::F_DUPFD_CLOEXEC, 0) };
        if fd < 0 {
            return;
        }
        let (fd, mut info) = (unsafe { OwnedFd::from_raw_fd(fd) }, self.info);
        self.pusher = Pusher::new(RING_FRAME, move || {
            unsafe { libc::ioctl(fd.as_raw_fd(), FBIOPAN_DISPLAY, info.as_mut_ptr()) };
        });
    }

    #[cfg(not(target_os = "linux"))]
    fn push_apart(&mut self) {}

    /// Программа закрывается: последний кадр выводим сами, поток уже не успеет.
    fn flush(&mut self) {
        if self.pusher.take().is_some() {
            #[cfg(target_os = "linux")]
            unsafe {
                libc::ioctl(self.fd, FBIOPAN_DISPLAY, self.info.as_mut_ptr());
            }
        }
    }

    /// Возвращает на стекло то, что рисует прошивка.
    fn give_back(&mut self) {
        self.active = false;
        if self.ours {
            self.ours = false;
            #[cfg(target_os = "linux")]
            if unsafe { libc::ioctl(self.fd, FBIOPUT_VSCREENINFO, self.info.as_mut_ptr()) } != 0 {
                self.errors += 1;
            }
        } else if !self.pages {
            let original = self.original.clone();
            self.submit(&original);
        }
    }

    /// Готовит экран к нашему кадру. `false` — его занимает прошивка.
    fn take(&mut self, now: Instant) -> bool {
        if self.theirs.is_some() {
            self.wait_for_clock(now);
        } else if self.active {
            self.guard(now);
        }
        if self.theirs.is_some() {
            return false;
        }
        if !self.active {
            let mut cur = vec![0u8; self.len];
            if !self.read_into(&mut cur) {
                return false;
            }
            self.original = cur;
            self.foreign = 0;
            self.active = true;
        }
        true
    }

    /// Поверх нас нарисовали не часы? Число громкости крупнее часов и меняется много раз в секунду.
    fn is_theirs(&mut self, cur: &[u8], now: Instant) -> bool {
        let quick = self.clock_at.is_some_and(|at| now.saturating_duration_since(at) < THEIR_PACE);
        if !quick {
            self.foreign = 0;
            self.clock.clone_from(&self.original);
        }
        if cur != self.original.as_slice() {
            self.foreign += 1;
        }
        let taller = match (lit_rows(cur), lit_rows(&self.clock)) {
            (Some(cur), Some(clock)) => cur.0 < clock.0 || cur.1 > clock.1,
            _ => false,
        };
        taller || self.foreign >= THEIR_FRAMES
    }

    /// Прошивка показывает своё. Отдаём ей экран, пока она не вернёт часы.
    fn wait_for_clock(&mut self, now: Instant) {
        let Some(changed) = self.theirs else { return };
        let mut cur = vec![0u8; self.len];
        if !self.read_into(&mut cur) {
            return;
        }
        if cur == self.clock || (cur == self.original && now.saturating_duration_since(changed) >= THEIR_REST) {
            self.theirs = None;
            self.clock_at = None;
        } else if cur != self.original {
            self.original = cur;
            self.theirs = Some(now);
        }
    }

    /// Показывает кадр; `mix` меньше единицы — глаза ещё проявляются. `false` — экран занят прошивкой.
    fn draw(&mut self, next: &[u8], mix: f64, now: Instant) -> bool {
        if !self.take(now) {
            return false;
        }
        if mix >= 1.0 {
            self.submit(next);
            return true;
        }
        // Сначала гасим часы в чёрный, затем проявляем глаза из чёрного — без наложения цифр.
        let (from, k) = if mix < 0.35 { (&self.original[..], 1.0 - mix / 0.35) } else { (next, (mix - 0.35) / 0.65) };
        let frame: Vec<u8> = from.iter().map(|&v| (f64::from(v) * k).round() as u8).collect();
        self.submit(&frame);
        true
    }

    /// Закрывает глаза и открывает часы: `from` — последний кадр, `u` от 0 до 1.
    fn close_to_clock(&mut self, from: &[u8], u: f64, now: Instant) {
        if self.active && self.take(now) {
            let frame = face::MaxFace::closing(from, &self.original, u);
            self.submit(&frame);
        }
    }

    /// Смотрит, что рисует прошивка. Часы только запоминаем, остальному уступаем экран.
    fn guard(&mut self, now: Instant) {
        let mut cur = vec![0u8; self.len];
        if !self.read_into(&mut cur) || cur == if self.pages { self.original.as_slice() } else { self.last.as_slice() } {
            return;
        }
        let theirs = self.is_theirs(&cur, now);
        self.original = cur;
        self.clock_at = Some(now);
        if theirs {
            // Без второй страницы на стекле уже её картинка.
            if self.pages { self.give_back(); }
            self.active = false;
            self.theirs = Some(now);
        }
    }

    fn draw_ring(&mut self, next: &[u8], priority: bool, now: Instant) -> bool {
        let mut cur = vec![0u8; self.len];
        if !self.read_into(&mut cur) {
            return false;
        }
        if !priority && self.active && cur != self.last {
            // В режиме покоя/музыки не перебиваем кольцо Алисы.
            self.active = false;
            self.yielded = true;
            self.yielded_quiet_since = None;
        }
        if self.yielded && !priority {
            if cur.iter().all(|&b| b == 0) {
                let since = *self.yielded_quiet_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= RING_RESUME_QUIET {
                    self.yielded = false;
                    self.yielded_quiet_since = None;
                } else {
                    return false;
                }
            } else {
                self.yielded_quiet_since = None;
                return false;
            }
        }
        if priority {
            self.yielded = false;
            self.yielded_quiet_since = None;
        }
        if !self.active || cur != self.last {
            self.original.copy_from_slice(&cur);
            self.active = true;
        }
        self.submit(next)
    }

    fn restore_screen(&mut self) {
        if !self.active {
            return;
        }
        self.give_back();
    }

    fn release_ring(&mut self) {
        self.yielded_quiet_since = None;
        if !self.active {
            self.yielded = false;
            return;
        }
        self.active = false;
        self.yielded = false;
        let mut cur = vec![0u8; self.len];
        if self.read_into(&mut cur) && cur == self.last {
            let zeros = vec![0u8; self.len];
            self.submit(&zeros);
        }
    }

    fn channels(&self) -> [usize; 3] {
        self.channels
    }
}

#[cfg(target_os = "linux")]
impl Drop for Fb {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.cast(), if self.pages { 2 * self.len } else { self.len });
            libc::close(self.fd);
        }
    }
}

/// Помещается ли в память экрана вторая страница и умеет ли драйвер её показывать.
#[cfg(target_os = "linux")]
fn has_pages(fd: libc::c_int, height: u32, len: usize) -> bool {
    let mut fix = [0u8; 96];
    if unsafe { libc::ioctl(fd, FBIOGET_FSCREENINFO, fix.as_mut_ptr()) } != 0 {
        return false;
    }
    // Имя занимает 16 байт, дальше адрес памяти, его длина зависит от разрядности.
    let at = 16 + size_of::<usize>();
    let memory = u32::from_ne_bytes([fix[at], fix[at + 1], fix[at + 2], fix[at + 3]]);
    let step = u16::from_ne_bytes([fix[at + 18], fix[at + 19]]);
    height > 1 && u32::from(step) == height && memory as usize >= 2 * len
}

/// В проверках вторая страница лежит в соседнем файле.
#[cfg(not(target_os = "linux"))]
fn page_two(dev: &Path) -> std::path::PathBuf {
    dev.with_extension("page2")
}

#[cfg(target_os = "linux")]
fn parse_channels(info: &[u32; 40], fallback: [usize; 3]) -> [usize; 3] {
    let fields = [8, 11, 14].map(|i| (info[i], info[i + 1], info[i + 2]));
    let mut offsets = fields.map(|(off, _, _)| off);
    offsets.sort_unstable();
    if offsets == [0, 8, 16] && fields.iter().all(|&(_, len, msb)| len == 8 && msb == 0) {
        fields.map(|(off, _, _)| (off / 8) as usize)
    } else {
        fallback
    }
}

/// Проверяет, что sysfs-узел описывает ожидаемый фреймбуфер Станции Макс.
fn check_fb_attrs(sys: &Path, name: &str, size: &str, stride: &str, bpp: &str) -> bool {
    let ok = |attr: &str, want: &str| {
        fs::read_to_string(sys.join(attr))
            .ok()
            .is_some_and(|s| s.trim() == want)
    };
    ok("name", name) && ok("virtual_size", size) && ok("stride", stride) && ok("bits_per_pixel", bpp)
}

/// Возвращает триггер `led_ring_fb` на каналах `station2:*:ring*`, если прошлый запуск оставил `none`.
pub(super) fn ensure_ring_triggers(sys: &Path) -> usize {
    let Ok(dir) = fs::read_dir(sys) else { return 0 };
    let mut restored = 0;
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if !name.starts_with("station2:") || !name.contains(":ring") {
            continue;
        }
        let trig_path = e.path().join("trigger");
        if let Ok(raw) = fs::read_to_string(&trig_path)
            && super::current_trigger(&raw) == "none"
            && raw.split_whitespace().any(|t| t == "led_ring_fb")
        {
            let _ = fs::write(e.path().join("brightness"), "0");
            if fs::write(&trig_path, "led_ring_fb\n").is_ok() {
                restored += 1;
            }
        }
    }
    restored
}

/// Насколько ровно идут кадры.
#[derive(Default)]
struct Pace {
    since: Option<Instant>,
    previous: Option<Instant>,
    frames: u32,
    longest: Duration,
    last: (u32, u32),
}

impl Pace {
    fn count(&mut self, now: Instant) {
        // После перерыва считаем заново.
        if self.previous.is_none_or(|at| now.saturating_duration_since(at) > Duration::from_secs(1)) {
            (self.since, self.frames, self.longest) = (Some(now), 0, Duration::ZERO);
        } else {
            self.frames += 1;
            self.longest = self.longest.max(self.previous.map_or(Duration::ZERO, |at| now.saturating_duration_since(at)));
        }
        self.previous = Some(now);
        if self.since.is_some_and(|at| now.saturating_duration_since(at) >= Duration::from_secs(1)) {
            self.last = (self.frames, self.longest.as_millis() as u32);
            (self.since, self.frames, self.longest) = (Some(now), 0, Duration::ZERO);
        }
    }
}

struct ExitFade {
    started: Instant,
    from_screen: Vec<u8>,
    from_ring: Vec<u8>,
}

pub(super) struct MaxPanel {
    screen: Fb,
    ring: Option<Fb>,
    face: face::MaxFace,
    eq: face::MaxEq,
    eq_shown: bool,
    ring_shown: face::RingRgb,
    ring_from: Option<(face::RingRgb, Instant)>,
    ring_kind: Option<u8>,
    last_tick: Option<Instant>,
    /// Когда рисовать следующий кадр.
    due: Option<Instant>,
    pace: Pace,
    enter_started: Option<Instant>,
    exit: Option<ExitFade>,
    record: bool,
    pub(super) frames: u64,
}

impl MaxPanel {
    pub(super) fn discover() -> Option<Self> {
        Self::open(
            crate::hardware::station_model().id,
            Path::new("/sys/class/graphics/fb4"),
            Path::new("/dev/graphics/fb4"),
            Path::new("/sys/class/graphics/fb5"),
            Path::new("/dev/graphics/fb5"),
        )
    }

    pub(super) fn open(
        model: &str,
        screen_sys: &Path,
        screen_dev: &Path,
        ring_sys: &Path,
        ring_dev: &Path,
    ) -> Option<Self> {
        if model != "max" {
            return None;
        }
        if !check_fb_attrs(screen_sys, "YNDX LED screen", "25,16", "75", "24") {
            return None;
        }
        let screen = Fb::open(screen_dev, SCREEN_BYTES, [0, 1, 2])?;
        let ring = check_fb_attrs(ring_sys, "YNDX LED ring", "24,1", "72", "24")
            .then(|| Fb::open(ring_dev, RING_BYTES, [2, 1, 0]))
            .flatten()
            .map(|mut ring| {
                ring.push_apart();
                ring
            });
        if let Some(r) = &ring {
            log::info!(
                "подсветка: Станция Макс fb4 (25×16) и fb5 (24×1, каналы {:?})",
                r.channels()
            );
        } else {
            log::info!("подсветка: Станция Макс fb4 (25×16), кольцо fb5 недоступно");
        }
        Some(Self {
            screen,
            ring,
            face: face::MaxFace::default(),
            eq: face::MaxEq::default(),
            eq_shown: false,
            ring_shown: [[0.0; 3]; face::RING],
            ring_from: None,
            ring_kind: None,
            last_tick: None,
            due: None,
            pace: Pace::default(),
            enter_started: None,
            record: false,
            exit: None,
            frames: 0,
        })
    }

    pub(super) fn has_ring(&self) -> bool {
        self.ring.is_some()
    }

    pub(super) fn errors(&self) -> u64 {
        self.screen.errors + self.ring.as_ref().map_or(0, |r| r.errors)
    }

    /// Глаза и часы Алисы на разных страницах экрана.
    pub(super) fn pages(&self) -> bool {
        self.screen.pages
    }

    /// Когда рисовать следующий кадр. Срок считаем от прошлого, чтобы время рисования не копилось.
    pub(super) fn next_frame(&mut self, now: Instant) -> Instant {
        let due = self.due.map_or(now, |due| due + FRAME);
        // Отстали больше чем на кадр: не догоняем рывком.
        let due = if due + FRAME < now { now + FRAME } else { due };
        self.due = Some(due);
        self.pace.count(now);
        due
    }

    /// Сколько кадров драйвер передал на стекло с загрузки колонки, вместе с часами прошивки. Наш счётчик кадров
    /// показывал 60, пока до стекла доходил один.
    pub(super) fn on_glass(&self) -> Option<u64> {
        fs::read_to_string("/sys/class/graphics/fb4/device/statistics/transfer_bytes_histo_256-511").ok()?.trim().parse().ok()
    }

    /// Кадров за последнюю полную секунду и самый долгий промежуток между ними, мс.
    pub(super) fn pace(&self) -> (u32, u32) {
        self.pace.last
    }

    pub(super) fn ring_channels(&self) -> Option<[usize; 3]> {
        self.ring.as_ref().map(Fb::channels)
    }

    /// На экране пластинка винил-режима.
    pub(super) fn showing_record(&self) -> bool {
        self.record && self.active()
    }

    /// На экране музыкальный эквалайзер или глаза под музыку.
    pub(super) fn showing_eq(&self) -> bool {
        self.eq_shown && self.screen.active
    }

    /// Эквалайзер ещё доигрывает падение столбиков или пиков.
    pub(super) fn eq_active(&self) -> bool {
        self.eq.active()
    }

    pub(super) fn exiting(&self) -> bool {
        self.exit.is_some()
    }

    pub(super) fn active(&self) -> bool {
        self.screen.active || self.ring.as_ref().is_some_and(|r| r.active)
    }

    fn reset_ring_fade(&mut self) {
        self.ring_shown = [[0.0; 3]; face::RING];
        self.ring_from = None;
        self.ring_kind = None;
    }

    fn paint_ring_rgb(
        &mut self,
        rgb: &face::RingRgb,
        brightness: f64,
        kind: u8,
        cut: bool,
        priority: bool,
        now: Instant,
    ) {
        if self.ring.is_none() {
            return;
        }
        if self.ring_kind != Some(kind) {
            if self.ring_kind.is_some() && !cut {
                self.ring_from = Some((self.ring_shown, now));
            } else {
                self.ring_from = None;
            }
            self.ring_kind = Some(kind);
        }
        let mut want = *rgb;
        if let Some((from, at)) = self.ring_from {
            let x = (now.saturating_duration_since(at).as_secs_f64() / crate::led_midi::RING_FADE)
                .clamp(0.0, 1.0);
            if x >= 1.0 {
                self.ring_from = None;
            } else {
                let s = x * x * (3.0 - 2.0 * x);
                for i in 0..face::RING {
                    for c in 0..3 {
                        want[i][c] = from[i][c] * (1.0 - s) + want[i][c] * s;
                    }
                }
            }
        }
        self.ring_shown = want;
        let bytes = self.encode_ring(&want, brightness.clamp(0.0, 1.0));
        if let Some(ring) = &mut self.ring {
            ring.draw_ring(&bytes, priority, now);
        }
    }

    pub(super) fn paint_ring_only(
        &mut self,
        rgb: &face::RingRgb,
        brightness: f64,
        kind: u8,
        cut: bool,
        priority: bool,
        now: Instant,
    ) {
        self.exit = None;
        self.record = false;
        self.eq_shown = false;
        self.screen.restore_screen();
        self.paint_ring_rgb(rgb, brightness, kind, cut, priority, now);
        self.frames += 1;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_music(
        &mut self,
        style: crate::settings::MusicDisplayStyle,
        sound: &crate::music_meter::Sound,
        t: f64,
        screen_bright: f64,
        ring_rgb: Option<&face::RingRgb>,
        ring_bright: f64,
        cut_ring: bool,
        color: &dyn Fn(f64, f64) -> [f64; 3],
        now: Instant,
    ) {
        use crate::settings::MusicDisplayStyle;
        self.exit = None;
        self.record = false;
        let dt = self.tick_dt(now);
        match style {
            MusicDisplayStyle::Off => {
                self.eq_shown = false;
                self.enter_started = None;
                self.eq.reset();
                self.screen.restore_screen();
            }
            MusicDisplayStyle::Eyes => {
                let start = *self.enter_started.get_or_insert_with(|| {
                    self.face.reset();
                    now
                });
                let fade = (now.saturating_duration_since(start).as_secs_f64() / ENTER_FADE_S)
                    .clamp(0.0, 1.0);
                let level = (255.0 * screen_bright.clamp(0.25, 1.0)).round() as u8;
                let frame = self.face.render_music_eyes(dt, sound, level);
                if !self.screen.draw(&frame, fade, now) {
                    self.give_way();
                    return;
                }
                self.eq_shown = true;
            }
            _ => {
                let start = *self.enter_started.get_or_insert(now);
                let fade = (now.saturating_duration_since(start).as_secs_f64() / ENTER_FADE_S)
                    .clamp(0.0, 1.0);
                let level = (255.0 * screen_bright.clamp(0.25, 1.0)).round() as u8;
                let frame = self.eq.render_music(style, sound, t, level, color);
                if !self.screen.draw(&frame, fade, now) {
                    self.give_way();
                    return;
                }
                self.eq_shown = true;
            }
        }
        if let Some(rgb) = ring_rgb {
            self.paint_ring_rgb(rgb, ring_bright, 5, cut_ring, false, now);
        } else if self.ring_kind == Some(5) {
            if let Some(ring) = &mut self.ring {
                ring.release_ring();
            }
            self.reset_ring_fade();
        }
        self.frames += 1;
    }

    fn encode_ring(&self, rgb: &face::RingRgb, brightness: f64) -> [u8; RING_BYTES] {
        let ch = self.ring.as_ref().map_or([2, 1, 0], Fb::channels);
        let mut out = [0u8; RING_BYTES];
        for (i, px) in rgb.iter().enumerate() {
            let scaled = px.map(|v| (v * brightness).clamp(0.0, 1.0));
            let pwm = super::rgb_pwm(scaled);
            let off = i * 3;
            out[off + ch[0]] = pwm[0];
            out[off + ch[1]] = pwm[1];
            out[off + ch[2]] = pwm[2];
        }
        out
    }

    fn tick_dt(&mut self, now: Instant) -> f64 {
        self.last_tick
            .replace(now)
            .map_or(0.02, |prev| now.saturating_duration_since(prev).as_secs_f64().clamp(0.004, 0.08))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_expression(
        &mut self,
        expr: Expression,
        since: f64,
        voice: Option<f64>,
        hear: f64,
        doa_deg: Option<f64>,
        ring_color: [f64; 3],
        ring_override: Option<&face::RingRgb>,
        screen_bright: f64,
        ring_bright: f64,
        show_eyes: bool,
        priority: bool,
        music: Option<&crate::music_meter::Sound>,
        now: Instant,
    ) {
        self.exit = None;
        self.record = false;
        self.eq_shown = false;
        let dt = self.tick_dt(now);
        let enter_start = *self.enter_started.get_or_insert_with(|| {
            self.face.reset();
            now
        });
        let fade_in = (now.saturating_duration_since(enter_start).as_secs_f64() / ENTER_FADE_S).clamp(0.0, 1.0);
        if show_eyes {
            let level = (255.0 * screen_bright.clamp(0.25, 1.0)).round() as u8;
            let frame = self.face.render_screen_with_music(expr, dt, voice, hear, music, level);
            if !self.screen.draw(&frame, fade_in, now) {
                self.give_way();
                return;
            }
        } else {
            self.screen.restore_screen();
        }
        if self.ring.is_some() {
            let ring_rgb = ring_override.copied().unwrap_or_else(|| {
                let kick = music.map_or(0.0, |s| s.kick);
                self.face.render_ring_with_beat(expr, since, ring_color, hear, voice.unwrap_or(0.0), doa_deg, kick)
            });
            let kind = match expr {
                Expression::Mood(_) => 3,
                Expression::Mode(m) => 10 + m as u8,
            };
            self.paint_ring_rgb(&ring_rgb, ring_bright.clamp(0.2, 1.0), kind, false, priority, now);
        }
        self.frames += 1;
    }

    /// Экран у прошивки: кольцо тоже её, а глаза потом откроются заново.
    fn give_way(&mut self) {
        self.enter_started = None;
        self.eq_shown = false;
        if let Some(ring) = &mut self.ring {
            ring.active = false;
        }
        self.reset_ring_fade();
    }

    pub(super) fn paint_record(
        &mut self,
        visual: crate::vinyl::Visual,
        energy: f64,
        color: [f64; 3],
        screen_bright: f64,
        ring_bright: f64,
        now: Instant,
    ) {
        self.exit = None;
        self.record = true;
        self.eq_shown = false;
        let start = *self.enter_started.get_or_insert(now);
        let fade = (now.saturating_duration_since(start).as_secs_f64() / ENTER_FADE_S).clamp(0.0, 1.0);
        let level = (255.0 * screen_bright.clamp(0.35, 1.0)).round() as u8;
        let screen_ok = self.screen.draw(&face::MaxFace::render_record(visual, energy, 1.0, level), fade, now);
        if !screen_ok {
            self.enter_started = None;
            self.eq_shown = false;
        }
        if self.ring.is_some() {
            let rgb = face::MaxFace::render_record_ring(visual, energy, 1.0, color);
            self.paint_ring_rgb(&rgb, ring_bright.clamp(0.45, 1.0), 8, false, true, now);
        }
        self.frames += 1;
    }

    pub(super) fn paint_muted_ring(&mut self, ring_bright: f64, now: Instant) {
        self.exit = None;
        self.record = false;
        self.eq_shown = false;
        self.screen.restore_screen();
        if self.ring.is_some() {
            let rgb: face::RingRgb = std::array::from_fn(|i| {
                if i % 2 == 0 { [0.65, 0.0, 0.0] } else { [0.0; 3] }
            });
            self.paint_ring_rgb(&rgb, ring_bright.clamp(0.2, 1.0), 2, false, false, now);
        }
    }

    pub(super) fn begin_exit(&mut self, now: Instant) {
        if !self.active() {
            self.release();
            return;
        }
        self.record = false;
        self.eq_shown = false;
        self.enter_started = None;
        self.exit = Some(ExitFade {
            started: now,
            from_screen: self.screen.last.clone(),
            from_ring: self.ring.as_ref().map_or_else(Vec::new, |r| r.last.clone()),
        });
    }

    pub(super) fn step_exit(&mut self, now: Instant) {
        let Some(exit) = &self.exit else { return };
        let x = (now.saturating_duration_since(exit.started).as_secs_f64() / EXIT_FADE_S).clamp(0.0, 1.0);
        if x >= 1.0 {
            self.release();
            return;
        }
        let s = x * x * (3.0 - 2.0 * x);
        self.screen.close_to_clock(&exit.from_screen, x, now);
        if let Some(ring) = &mut self.ring
            && ring.active
            && exit.from_ring.len() == RING_BYTES
        {
            let faded: Vec<u8> = exit
                .from_ring
                .iter()
                .map(|&v| (f64::from(v) * (1.0 - s)).round() as u8)
                .collect();
            ring.submit(&faded);
        }
    }

    pub(super) fn yield_to_system(&mut self) {
        self.exit = None;
        self.record = false;
        self.eq_shown = false;
        self.enter_started = None;
        self.last_tick = None;
        self.screen.restore_screen();
        if let Some(ring) = &mut self.ring {
            ring.release_ring();
        }
        self.reset_ring_fade();
    }

    pub(super) fn release_for_exit(&mut self) {
        self.release();
        if let Some(ring) = &mut self.ring {
            ring.flush();
        }
    }

    pub(super) fn release(&mut self) {
        self.exit = None;
        self.record = false;
        self.eq_shown = false;
        self.enter_started = None;
        self.last_tick = None;
        self.screen.restore_screen();
        if let Some(ring) = &mut self.ring {
            ring.release_ring();
        }
        self.reset_ring_fade();
    }
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    use super::*;
    use std::time::Duration;

    fn fixture(name: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("max-led-{name}-{}", crate::settings::rand_hex(6)));
        let s4 = dir.join("sys4");
        let s5 = dir.join("sys5");
        fs::create_dir_all(&s4).unwrap();
        fs::create_dir_all(&s5).unwrap();
        for (attr, val) in [("name", "YNDX LED screen\n"), ("virtual_size", "25,16\n"), ("stride", "75\n"), ("bits_per_pixel", "24\n")] {
            fs::write(s4.join(attr), val).unwrap();
        }
        for (attr, val) in [("name", "YNDX LED ring\n"), ("virtual_size", "24,1\n"), ("stride", "72\n"), ("bits_per_pixel", "24\n")] {
            fs::write(s5.join(attr), val).unwrap();
        }
        let fb4 = dir.join("fb4");
        let fb5 = dir.join("fb5");
        fs::write(&fb4, vec![11u8; SCREEN_BYTES]).unwrap();
        fs::write(page_two(&fb4), vec![0u8; SCREEN_BYTES]).unwrap();
        fs::write(&fb5, vec![0u8; RING_BYTES]).unwrap();
        (dir, s4, fb4, s5, fb5)
    }

    /// 30.12.2026: «показать сейчас» писали в соседнее поле, драйвер не видел перемен, и стекло обновлялось только
    /// вместе с часами Алисы, раз в секунду.
    #[test]
    fn screen_settings_go_into_the_right_fields() {
        /// `struct fb_var_screeninfo` из `linux/fb.h`.
        #[repr(C)]
        struct Var {
            res: [u32; 2],
            res_virtual: [u32; 2],
            offset: [u32; 2],
            bits_per_pixel: u32,
            grayscale: u32,
            red: [u32; 3],
            green: [u32; 3],
            blue: [u32; 3],
            transp: [u32; 3],
            nonstd: u32,
            activate: u32,
        }
        use std::mem::offset_of;
        assert_eq!(YRES, offset_of!(Var, res) / 4 + 1);
        assert_eq!(YRES_VIRTUAL, offset_of!(Var, res_virtual) / 4 + 1);
        assert_eq!(YOFFSET, offset_of!(Var, offset) / 4 + 1);
        assert_eq!(ACTIVATE, offset_of!(Var, activate) / 4);
    }

    /// Кольцо выводится 14 мс. Рисование этого не ждёт, просьбы сливаются, последний кадр показан всегда.
    #[test]
    fn a_slow_ring_does_not_hold_the_frame() {
        use std::sync::{Arc, atomic::{AtomicU32, Ordering::SeqCst}};
        let (memory, shown, pushes) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let pusher = {
            let (memory, shown, pushes) = (memory.clone(), shown.clone(), pushes.clone());
            Pusher::new(Duration::from_millis(5), move || {
                let frame = memory.load(SeqCst);
                std::thread::sleep(Duration::from_millis(50));
                shown.store(frame, SeqCst);
                pushes.fetch_add(1, SeqCst);
            }).unwrap()
        };
        let at = Instant::now();
        for frame in 1..=100 {
            memory.store(frame, SeqCst);
            pusher.ask();
        }
        assert!(at.elapsed() < Duration::from_millis(40), "сто кадров ждали вывода: {:?}", at.elapsed());
        let until = Instant::now() + Duration::from_secs(5);
        while shown.load(SeqCst) != 100 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(shown.load(SeqCst), 100, "последний кадр");
        assert!(pushes.load(SeqCst) <= 3);
    }

    /// Что сейчас видно на экране.
    fn glass(panel: &MaxPanel, dev: &Path) -> Vec<u8> {
        fs::read(if panel.screen.ours { page_two(dev) } else { dev.to_path_buf() }).unwrap()
    }

    #[test]
    fn validates_attrs_preserves_clock_and_uses_bgr_for_ring() {
        let (dir, s4, fb4, s5, fb5) = fixture("clock");
        assert!(MaxPanel::open("midi", &s4, &fb4, &s5, &fb5).is_none());
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        assert_eq!(panel.ring_channels(), Some([2, 1, 0]));

        let t0 = Instant::now();
        panel.paint_expression(
            Expression::Mode(Mode::Listening),
            0.3,
            None,
            0.2,
            None,
            [0.0, 0.78, 1.0],
            None,
            1.0,
            1.0,
            true,
            true,
            None,
            t0,
        );
        let ring = fs::read(&fb5).unwrap();
        // BGR: blue (offset 0) > green (1) > red (2)
        assert!(ring[0] > ring[1] && ring[2] == 0, "expected BGR cyan: {:?}", &ring[..3]);

        // Прошивка обновила часы во время разговора — при выходе вернём новый кадр.
        let new_clock = vec![42u8; SCREEN_BYTES];
        fs::write(&fb4, &new_clock).unwrap();
        panel.paint_expression(
            Expression::Mode(Mode::Listening),
            0.6,
            None,
            0.2,
            None,
            [0.0, 0.78, 1.0],
            None,
            1.0,
            1.0,
            true,
            true,
            None,
            t0 + Duration::from_millis(300),
        );
        panel.begin_exit(t0 + Duration::from_millis(320));
        panel.step_exit(t0 + Duration::from_millis(700));
        assert!(!panel.exiting());
        assert_eq!(fs::read(&fb4).unwrap(), new_clock);
        assert_eq!(fs::read(&fb5).unwrap(), vec![0u8; RING_BYTES]);
        assert_eq!(panel.errors(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_record_turns_and_leaves_the_clock_behind() {
        let (dir, s4, fb4, s5, fb5) = fixture("record");
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        let brightest = |path: &Path| {
            let bytes = fs::read(path).unwrap();
            (0..face::RING).max_by_key(|i| bytes[i * 3..][..3].iter().map(|v| u32::from(*v)).sum::<u32>()).unwrap()
        };
        let now = Instant::now();
        let steady = crate::vinyl::Visual::steady;
        panel.paint_record(steady(0.0), 0.0, [0.0, 0.78, 1.0], 1.0, 1.0, now);
        assert!(panel.showing_record());
        panel.paint_record(steady(0.0), 0.0, [0.0, 0.78, 1.0], 1.0, 1.0, now + Duration::from_secs(1));
        let (top, fwd_ring, screen) = (brightest(&fb5), fs::read(&fb5).unwrap(), glass(&panel, &fb4));
        panel.paint_record(steady(0.25), 0.0, [0.0, 0.78, 1.0], 1.0, 1.0, now + Duration::from_secs(1));
        assert_eq!((top, brightest(&fb5)), (0, 6), "четверть оборота — четверть кольца");
        assert!(glass(&panel, &fb4) != screen, "пластинка повернулась");
        let slow = crate::vinyl::Visual { turn: 0.0, speed: 0.45, touched: true, fade: 1.0 };
        panel.paint_record(slow, 0.3, [0.0, 0.78, 1.0], 1.0, 1.0, now + Duration::from_secs(1));
        assert_ne!(fs::read(&fb5).unwrap(), fwd_ring, "замедление меняет цвет и хвост кольца");
        let fast = crate::vinyl::Visual { turn: 0.0, speed: 1.8, touched: true, fade: 1.0 };
        panel.paint_record(fast, 0.3, [0.0, 0.78, 1.0], 1.0, 1.0, now + Duration::from_secs(1));
        assert_ne!(fs::read(&fb5).unwrap(), fwd_ring, "ускорение меняет цвет и хвост кольца");
        let now = now + Duration::from_secs(1);
        panel.begin_exit(now);
        assert!(!panel.showing_record() && panel.exiting());
        panel.step_exit(now + Duration::from_secs(1));
        assert_eq!(glass(&panel, &fb4), vec![11u8; SCREEN_BYTES]);
        assert_eq!(panel.errors(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn release_does_not_overwrite_alice_ring() {
        let (dir, s4, fb4, s5, fb5) = fixture("alice");
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        panel.paint_expression(
            Expression::Mode(Mode::Speaking),
            0.5,
            Some(0.7),
            0.0,
            None,
            [0.0, 0.8, 1.0],
            None,
            1.0,
            1.0,
            true,
            true,
            None,
            Instant::now(),
        );
        let alice_ring = vec![99u8; RING_BYTES];
        fs::write(&fb5, &alice_ring).unwrap();
        panel.release();
        assert_eq!(fs::read(&fb5).unwrap(), alice_ring);
        let _ = fs::remove_dir_all(dir);
    }

    /// 29.12.2026: Алиса рисует часы раз в секунду, и под глазами они мелькали целый кадр.
    #[test]
    fn the_clock_and_the_eyes_live_on_different_pages() {
        let (dir, s4, fb4, s5, fb5) = fixture("pages");
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        assert!(panel.pages());
        let t0 = Instant::now();
        for i in 0..200u64 {
            let clock = vec![(i / 50) as u8 + 60; SCREEN_BYTES];
            fs::write(&fb4, &clock).unwrap();
            panel.paint_record(crate::vinyl::Visual::steady(0.0), 0.0, [1.0; 3], 1.0, 1.0, t0 + Duration::from_millis(i * 20));
            assert_eq!(fs::read(&fb4).unwrap(), clock, "страницу прошивки не трогаем");
            assert!(panel.screen.ours);
        }
        panel.release();
        assert_eq!(glass(&panel, &fb4), vec![63u8; SCREEN_BYTES], "часы свежие");
        assert!(!panel.screen.ours && !panel.active() && panel.errors() == 0);
        let _ = fs::remove_dir_all(dir);
    }

    /// Драйвер без второй страницы: рисуем поверх прошивки, часы возвращаем сами.
    #[test]
    fn works_without_a_second_page() {
        let (dir, s4, fb4, s5, fb5) = fixture("one-page");
        fs::remove_file(page_two(&fb4)).unwrap();
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        assert!(!panel.pages());
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        panel.paint_record(crate::vinyl::Visual::steady(0.0), 0.0, [1.0; 3], 1.0, 1.0, t0);
        panel.paint_record(crate::vinyl::Visual::steady(0.0), 0.0, [1.0; 3], 1.0, 1.0, ms(500));
        let record = fs::read(&fb4).unwrap();
        let clock = vec![77u8; SCREEN_BYTES];
        fs::write(&fb4, &clock).unwrap();
        panel.paint_record(crate::vinyl::Visual::steady(0.0), 0.0, [1.0; 3], 1.0, 1.0, ms(520));
        assert_eq!(fs::read(&fb4).unwrap(), record);
        panel.release();
        assert_eq!(fs::read(&fb4).unwrap(), clock);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sixty_even_frames_a_second() {
        let (dir, s4, fb4, s5, fb5) = fixture("pace60");
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        let t0 = Instant::now();
        let mut now = t0;
        // Рисование занимает от 2 до 9 мс, а кадры идут ровно.
        for i in 0..180u32 {
            now = panel.next_frame(now + Duration::from_millis(u64::from(2 + i * 5 % 8))).max(now);
        }
        let real = now.saturating_duration_since(t0).as_secs_f64();
        assert!((real - 3.0).abs() < 0.03, "180 кадров за {real:.3} с");
        assert!(panel.pace().0 >= 59 && panel.pace().1 <= 25, "{:?}", panel.pace());
        // Задержались на полсекунды: следующий кадр через шаг, а не пачка подряд.
        let late = now + Duration::from_millis(500);
        assert_eq!(panel.next_frame(late), late + FRAME);
        assert_eq!(panel.next_frame(late + FRAME), late + FRAME * 2);
        let _ = fs::remove_dir_all(dir);
    }

    /// Часы и число громкости, как их рисует прошивка: число выше часов.
    fn firmware(rows: std::ops::RangeInclusive<usize>, shade: u8) -> Vec<u8> {
        (0..SCREEN_BYTES).map(|i| if rows.contains(&(i / (face::W * 3))) && i % 9 < 3 { shade } else { 0 }).collect()
    }

    /// 29.12.2026: глаза перебивали число громкости, и экран мерцал.
    #[test]
    fn the_eyes_leave_while_the_volume_is_shown_and_open_again() {
        let (dir, s4, fb4, s5, fb5) = fixture("volume");
        let clock = firmware(4..=10, 90);
        fs::write(&fb4, &clock).unwrap();
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let paint = |panel: &mut MaxPanel, at| panel.paint_expression(Expression::Mode(Mode::Speaking), 0.5, Some(0.5), 0.0, None,
            [0.0, 0.8, 1.0], None, 1.0, 1.0, true, true, None, at);
        for i in 0..30 { paint(&mut panel, ms(i * 20)); }
        // Часов не видно, и новой минуты тоже.
        for (at, shade) in [(600, 90), (1600, 95)] {
            fs::write(&fb4, firmware(4..=10, shade)).unwrap();
            paint(&mut panel, ms(at));
            assert!(panel.screen.ours && glass(&panel, &fb4) != firmware(4..=10, shade));
        }
        // Число громкости выше часов: уступаем с первого кадра и экран, и кольцо.
        let number = firmware(3..=12, 80);
        let level = vec![33u8; RING_BYTES];
        fs::write(&fb4, &number).unwrap();
        fs::write(&fb5, &level).unwrap();
        for i in 0..40 {
            paint(&mut panel, ms(2000 + i * 20));
            assert_eq!((glass(&panel, &fb4), fs::read(&fb5).unwrap()), (number.clone(), level.clone()), "кадр {i}");
        }
        assert!(!panel.active());
        // Прошивка вернула часы: глаза открываются заново, с черты.
        fs::write(&fb4, firmware(4..=10, 95)).unwrap();
        for i in 0..40 { paint(&mut panel, ms(2800 + i * 20)); }
        assert!(panel.active() && glass(&panel, &fb4) != firmware(4..=10, 95));
        panel.release();
        assert_eq!(glass(&panel, &fb4), firmware(4..=10, 95));
        let _ = fs::remove_dir_all(dir);
    }

    /// Число вырастает из точки, которая не выше часов: узнаём по частым разным кадрам.
    #[test]
    fn a_growing_number_is_recognised_by_its_pace() {
        let (dir, s4, fb4, s5, fb5) = fixture("pace");
        fs::write(&fb4, firmware(4..=10, 90)).unwrap();
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        let t0 = Instant::now();
        panel.paint_record(crate::vinyl::Visual::steady(0.0), 0.0, [1.0; 3], 1.0, 1.0, t0);
        let ours = |panel: &MaxPanel| panel.screen.active;
        for i in 0..3u8 {
            assert!(ours(&panel), "кадр {i}");
            fs::write(&fb4, firmware(8..=9, 20 + i)).unwrap();
            panel.screen.guard(t0 + Duration::from_millis(500 + u64::from(i) * 20));
        }
        assert!(!ours(&panel));
        // Пока громкость показывали, сменилась минута: прежних часов не будет, ждём, пока картинка замрёт.
        fs::write(&fb4, firmware(4..=10, 91)).unwrap();
        let theirs = |panel: &mut MaxPanel, at| { let fb = &mut panel.screen; fb.wait_for_clock(t0 + Duration::from_millis(at)); fb.theirs.is_some() };
        assert!(theirs(&mut panel, 1000) && theirs(&mut panel, 2400) && !theirs(&mut panel, 2600));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn music_equalizer_renders_all_styles_respects_off_and_fades_back() {
        use crate::music_meter::{BANDS, Sound};
        use crate::settings::MusicDisplayStyle::*;
        let (dir, s4, fb4, s5, fb5) = fixture("eq");
        let clock = firmware(4..=10, 90);
        fs::write(&fb4, &clock).unwrap();
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        let sound = Sound {
            bands: std::array::from_fn(|b| 0.35 + 0.55 * (b as f64 / (BANDS - 1) as f64)),
            peaks: [0.9; BANDS],
            kick: 0.8,
            hats: 0.4,
            loud: 0.7,
            tone: 0.5,
            beat: true,
            dt: 1.0 / 60.0,
        };
        let color = |pos: f64, around: f64| crate::led_midi::frequency_color(pos, 0.0, around);
        let ring = [[0.2, 0.6, 1.0]; face::RING];
        let t0 = Instant::now();
        // Прогреваем плавное появление (ENTER_FADE_S = 0.10 с), чтобы все стили проверялись при fade = 1.0.
        panel.paint_music(Bars, &sound, 0.0, 1.0, Some(&ring), 1.0, false, &color, t0);
        let mut seen = std::collections::HashSet::new();
        for (i, style) in [
            Bars,
            OrionSpectrum,
            OrionColumns,
            OrionMirror,
            OrionPulse,
            OrionWave,
            MaxWaveCenter,
            MaxBarsBottom,
            MaxBarsCenter,
            MaxFlame,
            MaxBricks,
            MaxPads,
            MaxFluid,
            MaxRandom,
            Eyes,
        ]
        .into_iter()
        .enumerate()
        {
            let at = t0 + Duration::from_millis(200 + i as u64 * 40);
            panel.paint_music(style, &sound, 1.5, 1.0, Some(&ring), 1.0, false, &color, at);
            assert!(panel.showing_eq(), "{style:?} should show screen");
            let px = glass(&panel, &fb4);
            assert_ne!(px, clock, "{style:?} must draw over clock");
            assert!(px.iter().any(|&v| v > 20), "{style:?} must light pixels");
            assert_eq!(fs::read(&fb4).unwrap(), clock, "{style:?} must keep clock page untouched");
            if style != MaxRandom {
                assert!(seen.insert(px), "{style:?} produced duplicate frame");
            }
        }
        // Off leaves clock untouched while ring still paints.
        panel.paint_music(Off, &sound, 1.0, 1.0, Some(&ring), 1.0, false, &color, t0 + Duration::from_secs(1));
        assert!(!panel.showing_eq());
        assert_eq!(glass(&panel, &fb4), clock);
        assert!(fs::read(&fb5).unwrap().iter().any(|&v| v > 0));
        // Exit returns clock and clears ring.
        panel.begin_exit(t0 + Duration::from_millis(1200));
        panel.step_exit(t0 + Duration::from_millis(1800));
        assert!(!panel.exiting());
        assert_eq!(glass(&panel, &fb4), clock);
        assert_eq!(fs::read(&fb5).unwrap(), vec![0u8; RING_BYTES]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn ring_yields_to_alice_and_resumes_after_quiet() {
        let (dir, s4, fb4, s5, fb5) = fixture("ring-yield");
        let mut panel = MaxPanel::open("max", &s4, &fb4, &s5, &fb5).unwrap();
        let t0 = Instant::now();
        let ours = [120u8; RING_BYTES];
        let alice = [55u8; RING_BYTES];
        let ring = panel.ring.as_mut().unwrap();
        assert!(ring.draw_ring(&ours, false, t0));
        assert_eq!(fs::read(&fb5).unwrap(), ours);
        // Alice takes over the ring.
        fs::write(&fb5, &alice).unwrap();
        assert!(!ring.draw_ring(&ours, false, t0 + Duration::from_millis(50)));
        assert_eq!(fs::read(&fb5).unwrap(), alice);
        // Alice clears the ring, wait 499 ms -> still yielded, 500 ms -> resumes.
        fs::write(&fb5, vec![0u8; RING_BYTES]).unwrap();
        assert!(!ring.draw_ring(&ours, false, t0 + Duration::from_millis(100)));
        assert!(!ring.draw_ring(&ours, false, t0 + Duration::from_millis(599)));
        assert!(ring.draw_ring(&ours, false, t0 + Duration::from_millis(600)));
        assert_eq!(fs::read(&fb5).unwrap(), ours);
        let _ = fs::remove_dir_all(dir);
    }
}

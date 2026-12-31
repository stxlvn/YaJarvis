//! Имена серверов на Android без root.
//!
//! Ядро и плагины собраны статически (musl) и узнают DNS только из `/etc/resolv.conf`. На Android его нет,
//! а занять `127.0.0.1:53` для `dns-stub` без root нельзя, поэтому не находится ни один сервер.
//! Ядро запускает вместо себя свою копию, в которой этот путь заменён на `dns/ns` в папке данных, и так же
//! запускает плагины. Файл musl читает заново при каждом запросе: новый DNS действует сразу.
//! Замена пути в плагинах придумана в PR #332 (Dv2Corn).

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const ETC: &[u8] = b"/etc/resolv.conf";
/// Пока DNS сети неизвестен.
const FALLBACK: [&str; 2] = ["1.1.1.1", "8.8.8.8"];

static DATA: OnceLock<PathBuf> = OnceLock::new();

/// Работает ли подмена. Тогда же системный DNS нам недоступен: `ndc` без root не отвечает.
pub fn active() -> bool {
    DATA.get().is_some()
}

fn file(data: &Path) -> PathBuf {
    data.join("dns").join("ns")
}

/// Меняет путь к настройкам DNS внутри программы. `false` — такого пути в ней нет или новый не помещается.
fn patch(raw: &mut [u8], path: &str) -> bool {
    if !raw.starts_with(b"\x7fELF") || path.len() > ETC.len() {
        return false;
    }
    let (mut at, mut found) = (0, false);
    while let Some(next) = raw[at..].windows(ETC.len()).position(|w| w == ETC) {
        let start = at + next;
        at = start + ETC.len();
        // Без нуля на конце это не строка musl, а чей-то текст.
        if raw.get(at) == Some(&0) {
            raw[start..at].fill(0);
            raw[start..start + path.len()].copy_from_slice(path.as_bytes());
            found = true;
        }
    }
    found
}

/// Настройки для musl из файла `dns-stub`: по адресу на строку, не больше трёх.
fn config(upstream: Option<&str>) -> String {
    let mut list: Vec<IpAddr> = upstream.unwrap_or_default().lines()
        .filter_map(|line| line.trim().parse().ok())
        .filter(|ip: &IpAddr| !ip.is_loopback() && !ip.is_unspecified())
        .collect();
    if list.is_empty() {
        list = FALLBACK.iter().filter_map(|ip| ip.parse().ok()).collect();
    }
    list.iter().take(3).map(|ip| format!("nameserver {ip}\n")).collect()
}

/// Новые адреса: из панели или от сети.
pub fn update(upstream: Option<&str>) -> std::io::Result<()> {
    let Some(data) = DATA.get() else { return Ok(()) };
    let (path, text) = (file(data), config(upstream));
    if std::fs::read_to_string(&path).is_ok_and(|now| now == text) {
        return Ok(());
    }
    crate::settings::write_atomic(&path, text.as_bytes(), 0o644)
}

fn save_copy(from: &Path, to: &Path, path: &str) -> std::io::Result<bool> {
    let mut raw = std::fs::read(from)?;
    if !patch(&mut raw, path) {
        return Ok(false);
    }
    // Не держим в памяти две копии большого плагина.
    use std::io::Read;
    let same = std::fs::File::open(to).is_ok_and(|mut file| {
        let mut buf = [0u8; 16384];
        file.metadata().is_ok_and(|m| m.len() == raw.len() as u64)
            && raw.chunks(buf.len()).all(|part| {
                let dst = &mut buf[..part.len()];
                file.read_exact(dst).is_ok() && dst == part
            })
    });
    if !same {
        crate::settings::write_atomic(to, &raw, 0o700)?;
    }
    Ok(true)
}

/// Программа плагина для запуска в папке `cwd`: копия с путём к нашему файлу или она сама.
pub async fn plugin_exe(exe: &Path, cwd: &Path) -> PathBuf {
    if !active() { return exe.to_owned(); }
    let (binary, dir) = (exe.to_owned(), cwd.to_owned());
    tokio::task::spawn_blocking(move || prepare_plugin(&binary, &dir))
        .await.unwrap_or_else(|_| exe.to_owned())
}

fn prepare_plugin(exe: &Path, cwd: &Path) -> PathBuf {
    let Some(data) = DATA.get() else { return exe.to_path_buf() };
    let Ok(inside) = cwd.strip_prefix(data) else { return exe.to_path_buf() };
    let path = format!("{}dns/ns", "../".repeat(inside.components().count()));
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    let copy = exe.with_file_name(format!(".{name}.dns"));
    match save_copy(exe, &copy, &path) {
        Ok(true) => copy,
        Ok(false) => exe.to_path_buf(),
        Err(e) => {
            log::warn!("DNS: плагин {name} запущен без доступа к именам серверов: {e}");
            exe.to_path_buf()
        }
    }
}

/// Нужна ли подмена: Android, прав на порт 53 нет, настроек DNS для musl тоже.
#[cfg(all(target_os = "linux", target_env = "musl"))]
fn needed() -> bool {
    let root = unsafe { libc::geteuid() } == 0;
    !root
        && (Path::new("/system/bin/linker64").exists() || Path::new("/system/bin/linker").exists())
        && !Path::new("/etc/resolv.conf").exists()
}

/// Вызывается в начале работы, до сети и потоков. Если подмена нужна, процесс продолжается в копии ядра
/// с тем же номером и теми же ключами. Не вышло — ядро работает дальше как есть.
#[cfg(all(target_os = "linux", target_env = "musl"))]
pub fn start(data: &Path) {
    use std::os::unix::process::CommandExt;
    if !needed() {
        return;
    }
    let (Ok(data), Ok(exe)) = (data.canonicalize(), std::env::current_exe()) else { return };
    let copy = data.join("dns").join("core").join("jarvisd");
    let ready = || -> std::io::Result<bool> {
        std::fs::create_dir_all(copy.parent().unwrap_or(&data))?;
        if !file(&data).is_file() {
            let upstream = std::fs::read_to_string(data.join("dns").join("upstream")).ok();
            crate::settings::write_atomic(&file(&data), config(upstream.as_deref()).as_bytes(), 0o644)?;
        }
        Ok(exe == copy || save_copy(&exe, &copy, "dns/ns")?)
    };
    match ready() {
        Ok(true) if exe == copy => {
            let _ = DATA.set(data);
        }
        Ok(true) => {
            let mut args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
            // Рабочая папка меняется, поэтому папку данных передаём полным путём: последний ключ главнее.
            args.extend(["-data".into(), data.clone().into_os_string()]);
            let error = std::process::Command::new(&copy).args(args).current_dir(&data).exec();
            log::warn!("DNS: копия ядра не запустилась, имена серверов не найдутся: {error}");
        }
        Ok(false) => log::warn!("DNS: в ядре нет пути к настройкам DNS, имена серверов не найдутся"),
        Err(e) => log::warn!("DNS: копия ядра не записана, имена серверов не найдутся: {e}"),
    }
}

#[cfg(not(all(target_os = "linux", target_env = "musl")))]
pub fn start(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_keeps_the_original_and_replaces_outdated_contents() {
        let dir = std::env::temp_dir().join(format!("yj-dns-{}", crate::settings::rand_hex(8)));
        std::fs::create_dir(&dir).unwrap();
        let original = dir.join("plugin");
        let copy = dir.join(".plugin.dns");
        let binary = b"\x7fELF.. /etc/resolv.conf\0";
        std::fs::write(&original, binary).unwrap();
        std::fs::write(&copy, b"old").unwrap();
        for _ in 0..2 {
            assert!(save_copy(&original, &copy, "../../../dns/ns").unwrap());
            assert_eq!(std::fs::read(&original).unwrap(), binary);
            assert_eq!(std::fs::read(&copy).unwrap(), b"\x7fELF.. ../../../dns/ns\0\0");
        }
        assert!(save_copy(&original, &dir.join("missing/bin"), "dns/ns").is_err());
        assert_eq!(std::fs::read(&original).unwrap(), binary);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_the_musl_path_is_replaced() {
        let mut elf = b"\x7fELF..read /etc/resolv.conf please../etc/resolv.conf\0tail".to_vec();
        let before = elf.len();
        assert!(patch(&mut elf, "../../../dns/ns"));
        assert_eq!(elf.len(), before);
        assert!(elf.windows(17).any(|w| w == b"../../../dns/ns\0\0"));
        assert!(elf.windows(16).any(|w| w == ETC), "обычный текст не трогаем");
        assert!(elf.ends_with(b"\0tail"));
        assert!(!patch(&mut elf, "dns/ns"), "второй раз менять нечего");
        assert!(!patch(&mut b"#!/bin/sh /etc/resolv.conf\0".to_vec(), "dns/ns"), "не программа");
        assert!(!patch(&mut b"\x7fELF/etc/resolv.conf\0".to_vec(), "../../../../dns/ns"), "длинный путь не помещается");
    }

    #[test]
    fn musl_config_takes_the_same_servers_as_the_stub() {
        assert_eq!(config(Some("# от сети\n192.168.1.1\n2001:db8::1\n")), "nameserver 192.168.1.1\nnameserver 2001:db8::1\n");
        assert_eq!(config(Some("1.1.1.1\n9.9.9.9\n8.8.8.8\n4.4.4.4\n")).lines().count(), 3);
        for unknown in [None, Some(""), Some("# из панели\n127.0.0.1\n")] {
            assert_eq!(config(unknown), "nameserver 1.1.1.1\nnameserver 8.8.8.8\n");
        }
    }
}

//! Адаптер автономной точки доступа `YaJarvis-Setup` для Яндекс Станции Макс (Android 9).
//! Работает через встроенный `MaxWifi.dex` (`WifiManager`) под существующим root-процессом `jarvisd`.
//! Точка доступа открытая (без пароля Wi-Fi), список сетей снимается через `iw` до поднятия SoftAP.

use super::{ScanEntry, WifiSetupManager};
use std::net::Ipv4Addr;
#[cfg(target_os = "linux")]
use super::{AP_CIDR, AP_IP, AP_SSID, AP_TIMEOUT, SetupPhase, bind_dhcp_socket_on, merge_scan_entries, portal_router_on, run_dhcp_server, run_dns_server};
#[cfg(target_os = "linux")]
use crate::{led::Mode, sounds::WifiPrompt};
#[cfg(target_os = "linux")]
use std::{
    net::{SocketAddr, SocketAddrV4},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
#[cfg(target_os = "linux")]
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::Command,
    sync::{oneshot, watch},
    task::JoinHandle,
};

#[cfg(target_os = "linux")]
const MAX_WIFI_DEX: &[u8] = include_bytes!("../../../../android/wifi/MaxWifi.dex");
#[cfg(target_os = "linux")]
const WIFI_RESTORE: &str = "max-wifi.restore";
#[cfg(target_os = "linux")]
const WIFI_PACKAGE: &str = "com.yandex.tv.services.privileged";
const WIFI_SERVICE: &str = "com.yandex.tv.services.privileged/.wifi.WifiService";

#[allow(dead_code)]
pub(super) enum Request {
    Join { ssid: String, psk: String, hidden: bool },
    Cancel,
}

#[cfg(target_os = "linux")]
pub(super) fn ensure_dex(data_dir: &Path) -> Result<PathBuf, String> {
    let dest = data_dir.join("MaxWifi.dex");
    let up_to_date = std::fs::read(&dest).is_ok_and(|cur| cur == MAX_WIFI_DEX);
    if !up_to_date {
        crate::settings::write_atomic(&dest, MAX_WIFI_DEX, 0o644)
            .map_err(|e| format!("запись MaxWifi.dex: {e}"))?;
    }
    Ok(dest)
}

// Save only a setting we actually change. A component disabled by the owner
// must stay disabled, including after a crash or a normal jarvisd restart.
fn wifi_restore_action(dump: &str) -> Option<&'static str> {
    if !dump.contains(WIFI_SERVICE) { return None; }
    let (_, user) = dump.split_once("User 0:")?;
    let mut group = "";
    for line in user.lines().map(str::trim) {
        if line.starts_with("User ") { break; }
        if line.ends_with(':') { group = line; }
        if line == "com.yandex.tv.services.privileged.wifi.WifiService" || line == WIFI_SERVICE {
            return (group == "enabledComponents:").then_some("enable");
        }
    }
    Some("default-state")
}

#[cfg(target_os = "linux")]
fn set_wifi_service(action: &str) -> bool {
    std::process::Command::new("/system/bin/timeout")
        .args(["5", "/system/bin/pm", action, "--user", "0", WIFI_SERVICE])
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).contains("new state:"))
}

#[cfg(target_os = "linux")]
pub(super) fn restore_yandex_wifi_watchdog(data_dir: &Path) {
    let path = data_dir.join(WIFI_RESTORE);
    let Ok(action) = std::fs::read_to_string(&path) else { return };
    if matches!(action.as_str(), "default-state" | "enable") && set_wifi_service(&action) {
        let _ = std::fs::remove_file(path);
        log::info!("wifi_ap(max): исходное состояние сервиса Wi-Fi восстановлено");
    } else {
        log::warn!("wifi_ap(max): не удалось восстановить сервис Wi-Fi, повтор при запуске");
    }
}

#[cfg(target_os = "linux")]
fn pause_yandex_wifi_watchdog(data_dir: &Path) {
    let path = data_dir.join(WIFI_RESTORE);
    if path.exists() { return; }
    let Ok(out) = std::process::Command::new("/system/bin/timeout")
        .args(["5", "/system/bin/dumpsys", "package", WIFI_PACKAGE])
        .env_remove("LD_LIBRARY_PATH")
        .output() else { return };
    if !out.status.success() { return; }
    let Some(action) = wifi_restore_action(&String::from_utf8_lossy(&out.stdout)) else { return };
    if crate::settings::write_atomic(&path, action.as_bytes(), 0o600).is_err() { return; }
    if set_wifi_service("disable") {
        log::info!("wifi_ap(max): сервис Wi-Fi временно приостановлен");
    } else {
        log::warn!("wifi_ap(max): не удалось приостановить сервис Wi-Fi");
        restore_yandex_wifi_watchdog(data_dir);
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_iw_scan(raw: &str) -> Vec<ScanEntry> {
    raw.split("\nBSS ").enumerate().filter_map(|(i, bss)| {
        if i == 0 && !bss.starts_with("BSS ") {
            return None;
        }
        let (mut freq, mut signal, mut ssid) = (None, None, None);
        let mut secured = false;
        for line in bss.lines().skip(1).map(str::trim_start) {
            if let Some(rest) = line.strip_prefix("freq:") {
                freq = rest.split_whitespace().next()?.parse::<f32>().ok();
            } else if let Some(rest) = line.strip_prefix("signal:") {
                signal = rest.split_whitespace().next()?.parse::<f32>().ok();
            } else if let Some(rest) = line.strip_prefix("SSID:") {
                ssid = Some(crate::wifi::decode_wpa_ssid(rest.strip_prefix(' ').unwrap_or(rest)));
            } else if line.starts_with("RSN:") || line.starts_with("WPA:")
                || (line.starts_with("capability:") && line.contains("Privacy"))
            {
                secured = true;
            }
        }
        let ssid = ssid?;
        if ssid.is_empty() || ssid.chars().any(char::is_control) { return None; }
        Some(ScanEntry { ssid, signal: signal? as i32, secured, freq: freq?.round() as u32 })
    }).collect()
}

#[cfg(target_os = "linux")]
async fn scan_iw_wlan0() -> Vec<ScanEntry> {
    for (mode, seconds) in [("scan", 6), ("dump", 3)] {
        let mut iw = Command::new("/system/bin/iw");
        iw.kill_on_drop(true).args(["dev", "wlan0", "scan"]);
        if mode == "dump" { iw.arg("dump"); }
        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(seconds), iw.output()).await
            && out.status.success()
        {
            let entries = parse_iw_scan(&String::from_utf8_lossy(&out.stdout));
            if !entries.is_empty() { return entries; }
        }
    }
    Vec::new()
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_net_line(line: &str) -> Option<ScanEntry> {
    let rest = line.strip_prefix("NET\t")?;
    let mut parts = rest.splitn(4, '\t');
    let signal: i32 = parts.next()?.parse().ok()?;
    let freq: u32 = parts.next()?.parse().ok()?;
    let sec_flag = parts.next()?;
    let secured = match sec_flag {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    let ssid = parts.next()?;
    if ssid.is_empty() || ssid.chars().any(char::is_control) {
        return None;
    }
    Some(ScanEntry {
        ssid: ssid.to_string(),
        signal,
        secured,
        freq,
    })
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_ok_ip(line: &str) -> Option<Ipv4Addr> {
    let raw = line.strip_prefix("OK ")?.trim();
    crate::wifi::parse_usable_sta_ipv4(raw)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_ap_iface_ipv4(ip_addr_out: &str, exclude_ip: Option<Ipv4Addr>) -> Option<(String, Ipv4Addr)> {
    const AP_IFACES: &[&str] = &["ap0", "softap0", "swlan0", "wlan0"];
    let mut candidates: Vec<(String, Ipv4Addr)> = Vec::new();
    for line in ip_addr_out.lines() {
        let mut tok = line.split_whitespace();
        let _idx = tok.next()?;
        let iface = tok.next()?.trim_end_matches(':');
        if !AP_IFACES.contains(&iface) {
            continue;
        }
        if tok.next() != Some("inet") {
            continue;
        }
        let cidr = tok.next()?;
        let ip_str = cidr.split('/').next().unwrap_or(cidr);
        let Ok(ip) = ip_str.parse::<Ipv4Addr>() else { continue };
        if ip.is_loopback() || ip.is_unspecified() || ip.is_link_local() {
            continue;
        }
        if exclude_ip == Some(ip) {
            continue;
        }
        candidates.push((iface.to_string(), ip));
    }
    for name in AP_IFACES {
        if let Some(found) = candidates.iter().find(|(iface, _)| iface == name) {
            return Some(found.clone());
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn pick_fallback_iface() -> String {
    for name in ["ap0", "softap0", "swlan0"] {
        if Path::new("/sys/class/net").join(name).exists() {
            return name.to_string();
        }
    }
    "wlan0".to_string()
}

#[cfg(target_os = "linux")]
async fn read_ip_addr_out() -> String {
    Command::new("/system/bin/ip")
        .args(["-4", "-o", "addr", "show"])
        .output()
        .await
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
async fn run_ip(args: &[&str]) -> Result<(), String> {
    let out = Command::new("/system/bin/ip")
        .args(args)
        .output()
        .await
        .map_err(|e| format!("ip {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ip {}: {}", args.join(" "), err.trim()));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn cleanup_manual_net(iface: &str) {
    let _ = Command::new("/system/bin/ip")
        .args(["route", "del", "192.168.4.0/24", "dev", iface, "table", "local_network"])
        .status()
        .await;
    let _ = Command::new("/system/bin/ip")
        .args(["addr", "del", AP_CIDR, "dev", iface])
        .status()
        .await;
}

#[cfg(target_os = "linux")]
async fn stop_tasks(cancel_tx: Option<watch::Sender<bool>>, tasks: Vec<JoinHandle<()>>) {
    if let Some(tx) = cancel_tx {
        let _ = tx.send(true);
    }
    for mut h in tasks {
        let _ = tokio::time::timeout(Duration::from_millis(800), &mut h).await;
        h.abort();
    }
}

#[cfg(target_os = "linux")]
async fn bind_portal_listener(ap_ip: Ipv4Addr) -> Result<(TcpListener, u16), String> {
    match TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(ap_ip, 80))).await {
        Ok(l) => Ok((l, 80)),
        Err(e80) => {
            log::warn!("wifi_ap(max): порт 80 на {ap_ip} занят ({e80}), пробую 8081");
            let l = TcpListener::bind(SocketAddr::V4(SocketAddrV4::new(ap_ip, 8081)))
                .await
                .map_err(|e| format!("HTTP порт 8081 на {ap_ip}: {e}"))?;
            Ok((l, 8081))
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn start(mgr: Arc<WifiSetupManager>) -> Result<(), String> {
    let (dex_path, rx) = {
        let mut st = mgr.inner.lock().unwrap();
        if st.phase != SetupPhase::Idle {
            return Ok(());
        }
        let dex_path = ensure_dex(&mgr.maintenance.data_dir)?;
        let (tx, rx) = oneshot::channel();
        st.phase = SetupPhase::Starting;
        st.last_error = None;
        st.max_request = Some(tx);
        (dex_path, rx)
    };
    let prev_sta_ip = crate::wifi::connected_sta_ipv4().0;
    tokio::spawn(run_session(mgr, dex_path, prev_sta_ip, rx));
    Ok(())
}

#[cfg(target_os = "linux")]
async fn run_session(
    mgr: Arc<WifiSetupManager>,
    dex_path: PathBuf,
    prev_sta_ip: Option<Ipv4Addr>,
    mut req_rx: oneshot::Receiver<Request>,
) {
    let mut scan: Vec<ScanEntry> = scan_iw_wlan0().await;
    let dir = mgr.maintenance.data_dir.clone();
    let _ = tokio::task::spawn_blocking(move || pause_yandex_wifi_watchdog(&dir)).await;

    mgr.mdns.set_ap_active(true);
    tokio::time::sleep(Duration::from_millis(350)).await;

    let mut child = match Command::new("/system/bin/app_process64")
        .args(["/system/bin", "MaxWifi"])
        .env("CLASSPATH", &dex_path)
        .env_remove("LD_LIBRARY_PATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            log::warn!("wifi_ap(max): не удалось запустить MaxWifi.dex: {e}");
            finish_state(&mgr, Some(format!("Запуск MaxWifi: {e}")), true).await;
            return;
        }
    };

    let mut child_stdin = child.stdin.take();
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        finish_state(&mgr, Some("Не удалось открыть вывод MaxWifi".into()), true).await;
        return;
    };
    let mut lines = BufReader::new(stdout).lines();

    if let Some(ref mut sin) = child_stdin {
        if sin.write_all(b"OPEN\n").await.is_err() || sin.flush().await.is_err() {
            let _ = child.kill().await;
            finish_state(&mgr, Some("Не удалось передать параметры точке доступа".into()), true).await;
            return;
        }
    }

    // Ждём список сетей и READY (до 35 с) или раннюю отмену.
    let mut ready = false;
    let mut cancelled_early = false;
    let start_deadline = tokio::time::Instant::now() + Duration::from_secs(35);
    loop {
        tokio::select! {
            req = &mut req_rx => {
                if matches!(req, Ok(Request::Cancel) | Err(_)) {
                    cancelled_early = true;
                    break;
                }
            }
            res = tokio::time::timeout_at(start_deadline, lines.next_line()) => {
                match res {
                    Ok(Ok(Some(line))) => {
                        let line = line.trim_end_matches('\r');
                        if let Some(entry) = parse_net_line(line) {
                            scan.push(entry);
                        } else if line == "READY" {
                            ready = true;
                            break;
                        } else if line == "FAIL" {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        }
    }

    if cancelled_early || !ready {
        if let Some(mut sin) = child_stdin.take() {
            let _ = sin.write_all(b"CANCEL\n").await;
            let _ = sin.flush().await;
        }
        reap_child(&mut child).await;
        if !cancelled_early {
            log::warn!("wifi_ap(max): точка доступа не запустилась");
            let eng = mgr.engine.clone();
            eng.leds.flash_error();
            let _ = tokio::task::spawn_blocking(move || eng.play_wifi_prompt(WifiPrompt::Fail)).await;
        }
        finish_state(&mgr, (!cancelled_early).then(|| "Не удалось запустить точку доступа на Максе".into()), false).await;
        return;
    }

    let merged_scan = merge_scan_entries(scan);
    let scan_count = merged_scan.len();
    {
        let mut st = mgr.inner.lock().unwrap();
        st.cached_scan = merged_scan;
    }

    // Наличие IPv4 на интерфейсе точки не означает, что Android выдаёт адреса клиентам.
    let detected = parse_ap_iface_ipv4(&read_ip_addr_out().await, prev_sta_ip);
    let (iface, ap_ip, manual) = match detected {
        Some((iface, ip)) => {
            log::info!("wifi_ap(max): Android назначил адрес {ip} на {iface}");
            (iface, ip, false)
        }
        None => {
            let iface = pick_fallback_iface();
            let ip = Ipv4Addr::from(AP_IP);
            let setup = async {
                run_ip(&["addr", "replace", AP_CIDR, "dev", &iface]).await?;
                run_ip(&["link", "set", &iface, "up"]).await?;
                run_ip(&["route", "replace", "192.168.4.0/24", "dev", &iface, "src", "192.168.4.1", "table", "local_network"]).await
            }.await;
            if let Err(e) = setup {
                log::warn!("wifi_ap(max): ошибка настройки fallback-интерфейса {iface}: {e}");
                cleanup_manual_net(&iface).await;
                if let Some(mut sin) = child_stdin.take() {
                    let _ = sin.write_all(b"CANCEL\n").await;
                    let _ = sin.flush().await;
                }
                reap_child(&mut child).await;
                finish_state(&mgr, Some(e), true).await;
                return;
            }
            (iface, ip, true)
        }
    };

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let mut tasks: Vec<JoinHandle<()>> = Vec::new();
    let servers = async {
        let (listener, port) = bind_portal_listener(ap_ip).await?;
        // Reserve UDP/67 on the SoftAP interface only. Android may have its own
        // tethering server, or only configure the interface and leave clients offline.
        match bind_dhcp_socket_on(&iface) {
            Ok(sock) => {
                log::info!("wifi_ap(max): DHCP на {iface}, шлюз {ap_ip}");
                tasks.push(tokio::spawn(run_dhcp_server(sock, ap_ip, port, cancel_rx.clone())));
            }
            Err(e) if !manual && e.kind() == std::io::ErrorKind::AddrInUse => {
                log::info!("wifi_ap(max): UDP/67 занят на {iface}, оставлен DHCP Android");
            }
            Err(e) => return Err(format!("DHCP на {iface}: {e}")),
        }
        match tokio::net::UdpSocket::bind((ap_ip, 53)).await {
            Ok(sock) => tasks.push(tokio::spawn(run_dns_server(sock, ap_ip, cancel_rx.clone()))),
            Err(e) if !manual && e.kind() == std::io::ErrorKind::AddrInUse => {
                log::info!("wifi_ap(max): UDP/53 занят, оставлен DNS Android");
            }
            Err(e) => return Err(format!("DNS на {ap_ip}: {e}")),
        }
        let router = portal_router_on(mgr.clone(), ap_ip, port, false);
        let mut h_cancel = cancel_rx.clone();
        tasks.push(tokio::spawn(async move {
            let svc = router.into_make_service_with_connect_info::<SocketAddr>();
            if let Err(e) = axum::serve(listener, svc)
                .with_graceful_shutdown(async move {
                    while !*h_cancel.borrow() {
                        if h_cancel.changed().await.is_err() { break; }
                    }
                })
                .await
            {
                log::warn!("wifi_ap(max): HTTP сервер завершился: {e}");
            }
        }));
        Ok(port)
    }.await;

    let portal_port = match servers {
        Ok(port) => port,
        Err(e) => {
            log::warn!("wifi_ap(max): ошибка запуска серверов портала: {e}");
            stop_tasks(Some(cancel_tx), tasks).await;
            if manual {
                cleanup_manual_net(&iface).await;
            }
            if let Some(mut sin) = child_stdin.take() {
                let _ = sin.write_all(b"CANCEL\n").await;
                let _ = sin.flush().await;
            }
            reap_child(&mut child).await;
            finish_state(&mgr, Some(e), true).await;
            return;
        }
    };

    {
        mgr.inner.lock().unwrap().phase = SetupPhase::ApActive;
    }
    log::info!("wifi_ap(max): точка доступа «{AP_SSID}» поднята на {ap_ip}:{portal_port} (сетей: {scan_count})");
    let ap_deadline = tokio::time::Instant::now() + AP_TIMEOUT;
    mgr.engine.leds.show(Mode::Bluetooth, "#f59e0b", 65, AP_TIMEOUT);

    {
        let eng = mgr.engine.clone();
        let _ = tokio::task::spawn_blocking(move || eng.play_wifi_max_ready(ap_ip, portal_port)).await;
    }

    let mut child_lost = false;
    let action = loop {
        tokio::select! {
            req = &mut req_rx => break req.unwrap_or(Request::Cancel),
            line = lines.next_line() => match line {
                Ok(Some(l)) if l.trim() == "LOST" => {
                    log::warn!("wifi_ap(max): точка доступа остановлена извне — завершаю сеанс");
                    child_lost = true;
                    break Request::Cancel;
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => {
                    log::warn!("wifi_ap(max): процесс MaxWifi завершился извне — завершаю сеанс");
                    child_lost = true;
                    break Request::Cancel;
                }
            },
            _ = tokio::time::sleep_until(ap_deadline) => {
                log::info!("wifi_ap(max): таймаут 10 минут — возвращаюсь в обычный Wi-Fi");
                break Request::Cancel;
            }
        }
    };

    match action {
        Request::Join { ssid, psk, hidden } => {
            {
                let mut st = mgr.inner.lock().unwrap();
                st.phase = SetupPhase::Connecting;
                st.last_error = None;
            }
            tokio::time::sleep(Duration::from_millis(600)).await;
            mgr.engine.leds.show(Mode::Thinking, "#f59e0b", 65, Duration::from_secs(50));
            {
                let eng = mgr.engine.clone();
                let _ = tokio::task::spawn_blocking(move || eng.play_wifi_prompt(WifiPrompt::Connecting)).await;
            }

            stop_tasks(Some(cancel_tx), tasks).await;
            if manual {
                cleanup_manual_net(&iface).await;
            }

            if ssid.contains(['\r', '\n']) || psk.contains(['\r', '\n']) {
                if let Some(mut sin) = child_stdin.take() {
                    let _ = sin.write_all(b"CANCEL\n").await;
                    let _ = sin.flush().await;
                }
                reap_child(&mut child).await;
                finish_state(&mgr, Some("Некорректные символы в параметрах сети".into()), true).await;
                return;
            }

            let op = if hidden { "HIDDEN" } else { "JOIN" };
            let sent = if let Some(mut sin) = child_stdin.take() {
                sin.write_all(format!("{op}\n{ssid}\n{psk}\n").as_bytes()).await.is_ok()
                    && sin.flush().await.is_ok()
            } else {
                false
            };

            let mut connected_ip: Option<Ipv4Addr> = None;
            if sent {
                let join_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
                loop {
                    match tokio::time::timeout_at(join_deadline, lines.next_line()).await {
                        Ok(Ok(Some(line))) => {
                            let line = line.trim_end_matches('\r');
                            if let Some(ip) = parse_ok_ip(line) {
                                connected_ip = Some(ip);
                                break;
                            } else if line == "FAIL" {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            }
            reap_child(&mut child).await;

            if let Some(ip) = connected_ip {
                let panel_port = mgr.effective_panel_port();
                log::info!("wifi_ap(max): успешно подключено к «{ssid}», IP {ip}:{panel_port}");
                mgr.engine.leds.show(Mode::Bluetooth, "#22c55e", 70, Duration::from_secs(4));
                let eng = mgr.engine.clone();
                let _ = tokio::task::spawn_blocking(move || eng.play_wifi_connected(Some(ip), panel_port)).await;
                finish_state(&mgr, None, false).await;
            } else {
                log::warn!("wifi_ap(max): не удалось подключиться к «{ssid}», исходная сеть восстанавливается");
                mgr.engine.leds.flash_error();
                let eng = mgr.engine.clone();
                let _ = tokio::task::spawn_blocking(move || eng.play_wifi_prompt(WifiPrompt::Fail)).await;
                finish_state(&mgr, Some("Не удалось подключиться к выбранной сети. Макс вернулся к прежней.".into()), false).await;
            }
        }
        Request::Cancel => {
            stop_tasks(Some(cancel_tx), tasks).await;
            if manual {
                cleanup_manual_net(&iface).await;
            }
            if !child_lost {
                if let Some(mut sin) = child_stdin.take() {
                    let _ = sin.write_all(b"CANCEL\n").await;
                    let _ = sin.flush().await;
                }
            }
            reap_child(&mut child).await;
            mgr.engine.leds.set(Mode::Off);
            log::info!("wifi_ap(max): точка доступа отключена, возврат к обычному Wi-Fi");
            finish_state(&mgr, None, false).await;
        }
    }
}

#[cfg(target_os = "linux")]
async fn reap_child(child: &mut tokio::process::Child) {
    if tokio::time::timeout(Duration::from_secs(20), child.wait()).await.is_err() {
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
}

#[cfg(target_os = "linux")]
async fn finish_state(mgr: &Arc<WifiSetupManager>, err: Option<String>, flash_fail: bool) {
    let dir = mgr.maintenance.data_dir.clone();
    let _ = tokio::task::spawn_blocking(move || restore_yandex_wifi_watchdog(&dir)).await;
    if flash_fail {
        mgr.engine.leds.flash_error();
    }
    {
        let mut st = mgr.inner.lock().unwrap();
        st.phase = SetupPhase::Idle;
        st.max_request = None;
        if let Some(e) = err {
            st.last_error = Some(e);
        } else {
            st.last_error = None;
        }
    }
    mgr.mdns.set_ap_active(false);
    mgr.mdns.notify_network_change();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi_ap::{WifiSetupManager, portal_router_on};
    use crate::mdns::MdnsResponder;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn watchdog_preserves_existing_component_overrides() {
        let base = format!("{WIFI_SERVICE} filter\n    User 0: installed=true\n");
        assert_eq!(wifi_restore_action("User 0: installed=true"), None);
        assert_eq!(wifi_restore_action(&base), Some("default-state"));
        for (group, action) in [("enabled", Some("enable")), ("disabled", None)] {
            let dump = format!("{base}      {group}Components:\n        com.yandex.tv.services.privileged.wifi.WifiService\n");
            assert_eq!(wifi_restore_action(&dump), action);
        }
    }

    #[test]
    fn parses_iw_scan_entries() {
        let sample = "\
BSS 02:00:00:00:00:01(on wlan0) -- associated
\tfreq: 5180
\tcapability: ESS Privacy ShortPreamble SpectrumMgmt (0x0131)
\tsignal: -37.00 dBm
\tSSID: Office_5G
\tRSN:\t * Version: 1
BSS 02:00:00:00:00:02(on wlan0)
\tfreq: 2412.0
\tcapability: ESS ShortPreamble (0x0021)
\tsignal: -85.50 dBm
\tSSID: \\xd0\\x93\\xd0\\xbe\\xd1\\x81\\xd1\\x82\\xd1\\x8c
\tWPA:\t * Version: 1
BSS 02:00:00:00:00:03(on wlan0)
\tfreq: 2412
\tcapability: ESS ShortSlotTime (0x0401)
\tsignal: -94.00 dBm
\tSSID: OpenNet
BSS 02:00:00:00:00:04(on wlan0)
\tfreq: 2412
\tcapability: ESS Privacy (0x0411)
\tsignal: -86.00 dBm
\tSSID:
";
        let got = parse_iw_scan(sample);
        assert_eq!(
            got,
            vec![
                ScanEntry { ssid: "Office_5G".into(), signal: -37, secured: true, freq: 5180 },
                ScanEntry { ssid: "Гость".into(), signal: -85, secured: true, freq: 2412 },
                ScanEntry { ssid: "OpenNet".into(), signal: -94, secured: false, freq: 2412 },
            ]
        );
    }

    #[test]
    fn parses_net_lines_and_rejects_bad_entries() {
        assert_eq!(
            parse_net_line("NET\t-48\t5180\t1\tHome_5G"),
            Some(ScanEntry {
                ssid: "Home_5G".into(),
                signal: -48,
                secured: true,
                freq: 5180,
            })
        );
        assert_eq!(
            parse_net_line("NET\t-65\t2437\t0\tGuest"),
            Some(ScanEntry {
                ssid: "Guest".into(),
                signal: -65,
                secured: false,
                freq: 2437,
            })
        );
        assert!(parse_net_line("NET\t-60\t2412\t1\t").is_none());
        assert!(parse_net_line("NET\t-60\t2412\t2\tBadSec").is_none());
        assert!(parse_net_line("NET\t-60\t2412\t1\tEvil\x07SSID").is_none());
        assert!(parse_net_line("READY").is_none());
    }

    #[test]
    fn parses_ok_ip_and_ap_iface_ipv4() {
        assert_eq!(parse_ok_ip("OK 192.168.2.42"), Some(Ipv4Addr::new(192, 168, 2, 42)));
        assert_eq!(parse_ok_ip("OK 169.254.1.2"), None);
        assert_eq!(parse_ok_ip("FAIL"), None);

        let sample = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
8: wlan0    inet 192.168.2.42/24 brd 192.168.2.255 scope global wlan0\\       valid_lft forever
9: ap0    inet 192.168.43.1/24 brd 192.168.43.255 scope global ap0\\       valid_lft forever
";
        assert_eq!(
            parse_ap_iface_ipv4(sample, Some(Ipv4Addr::new(192, 168, 2, 42))),
            Some(("ap0".into(), Ipv4Addr::new(192, 168, 43, 1)))
        );

        let only_wlan_ap = "\
1: lo    inet 127.0.0.1/8 scope host lo
8: wlan0    inet 192.168.43.1/24 brd 192.168.43.255 scope global wlan0
";
        assert_eq!(
            parse_ap_iface_ipv4(only_wlan_ap, Some(Ipv4Addr::new(192, 168, 2, 42))),
            Some(("wlan0".into(), Ipv4Addr::new(192, 168, 43, 1)))
        );

        // Old STA IP must be skipped when checking whether Android assigned an AP IP.
        let still_old = "8: wlan0    inet 192.168.2.42/24 scope global wlan0\n";
        assert_eq!(parse_ap_iface_ipv4(still_old, Some(Ipv4Addr::new(192, 168, 2, 42))), None);
    }

    #[tokio::test]
    async fn portal_router_on_respects_dynamic_ap_ip_and_subnet() {
        let dir = std::env::temp_dir().join(format!("jarvis-max-wifi-{}", crate::settings::rand_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let store = crate::settings::Store::open(dir.join("settings.json")).unwrap();
        let host = crate::plugins::Host::new(dir.clone(), crate::plugins::Hooks::default());
        let proxy = crate::vpn::Proxy::new(store.clone());
        let mic = crate::audio::Mic::new(dir.join("mic.sock"), Box::new(|| 0));
        let player = crate::audio::Player::new(&dir, Box::new(|| 50), Box::new(|| 1.0));
        let leds = crate::led::Leds::new(Box::new({
            let st = store.clone();
            move || st.led_for()
        }));
        let journal = Arc::new(crate::journal::Journal::default());
        let tools = Arc::new(crate::tools::Tools::new(host.clone(), store.clone()));
        let (listener, _det) = crate::wake::Listener::new(&dir, &store, host.wake_training());
        let music = Arc::new(crate::music::Music::default());
        let timers = crate::timers::Timers::open(dir.join("timers.json"));
        let bio = Arc::new(crate::bio::BioStore::open(&dir));
        let raw_mic = crate::audio::spawn_raw_mic(dir.join("raw_mic.sock"), 1);
        let mdns = MdnsResponder::new(store.clone());
        let maintenance = crate::web::sale_prep::MaintenanceCtx {
            store: store.clone(),
            plugins: host.clone(),
            data_dir: dir.clone(),
            sale_prep_lock: Arc::new(tokio::sync::Mutex::new(())),
        };
        let engine = crate::engine::Engine::new(
            tokio::runtime::Handle::current(),
            store, host, proxy, mic, player, leds, journal, tools, listener, dir.clone(), music, timers, bio, raw_mic,
        );
        let mgr = WifiSetupManager::new(engine, mdns, maintenance);
        let ap_ip = Ipv4Addr::new(192, 168, 43, 1);

        // allow_loopback=false rejects 127.0.0.1 (outside 192.168.43.0/24).
        let denied = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let denied_addr = denied.local_addr().unwrap();
        let denied_srv = tokio::spawn(async move {
            let _ = axum::serve(denied, portal_router_on(mgr.clone(), ap_ip, 80, false).into_make_service_with_connect_info::<SocketAddr>()).await;
        });
        let mut s = tokio::net::TcpStream::connect(denied_addr).await.unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: 192.168.43.1\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 403"));
        denied_srv.abort();

        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn portal_router_on_redirects_foreign_host_to_dynamic_ip_and_port() {
        let dir = std::env::temp_dir().join(format!("jarvis-max-wifi-r-{}", crate::settings::rand_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let store = crate::settings::Store::open(dir.join("settings.json")).unwrap();
        let host = crate::plugins::Host::new(dir.clone(), crate::plugins::Hooks::default());
        let proxy = crate::vpn::Proxy::new(store.clone());
        let mic = crate::audio::Mic::new(dir.join("mic.sock"), Box::new(|| 0));
        let player = crate::audio::Player::new(&dir, Box::new(|| 50), Box::new(|| 1.0));
        let leds = crate::led::Leds::new(Box::new({
            let st = store.clone();
            move || st.led_for()
        }));
        let journal = Arc::new(crate::journal::Journal::default());
        let tools = Arc::new(crate::tools::Tools::new(host.clone(), store.clone()));
        let (listener, _det) = crate::wake::Listener::new(&dir, &store, host.wake_training());
        let music = Arc::new(crate::music::Music::default());
        let timers = crate::timers::Timers::open(dir.join("timers.json"));
        let bio = Arc::new(crate::bio::BioStore::open(&dir));
        let raw_mic = crate::audio::spawn_raw_mic(dir.join("raw_mic.sock"), 1);
        let mdns = MdnsResponder::new(store.clone());
        let maintenance = crate::web::sale_prep::MaintenanceCtx {
            store: store.clone(),
            plugins: host.clone(),
            data_dir: dir.clone(),
            sale_prep_lock: Arc::new(tokio::sync::Mutex::new(())),
        };
        let engine = crate::engine::Engine::new(
            tokio::runtime::Handle::current(),
            store, host, proxy, mic, player, leds, journal, tools, listener, dir.clone(), music, timers, bio, raw_mic,
        );
        let mgr = WifiSetupManager::new(engine, mdns, maintenance);
        let ap_ip = Ipv4Addr::new(192, 168, 43, 1);

        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(l, portal_router_on(mgr, ap_ip, 8081, true).into_make_service_with_connect_info::<SocketAddr>()).await;
        });
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /generate_204 HTTP/1.1\r\nHost: connectivitycheck.gstatic.com\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 302"));
        assert!(resp.to_ascii_lowercase().contains("location: http://192.168.43.1:8081/"));
        // A Max setup client cannot invoke maintenance, even with a direct POST.
        for path in ["/setup/sale-prep", "/setup/alice/rebind"] {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            let req = format!("POST {path} HTTP/1.1\r\nHost: 192.168.43.1:8081\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            s.write_all(req.as_bytes()).await.unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).await.unwrap();
            assert!(resp.starts_with("HTTP/1.1 302"));
        }
        srv.abort();

        let _ = std::fs::remove_dir_all(dir);
    }
}

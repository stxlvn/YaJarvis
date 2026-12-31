//! Адаптер автономной точки доступа `YaJarvis-Setup` для Яндекс Станции Макс (Android 9).
//! Работает через встроенный `MaxWifi.dex` (`WifiManager`) под существующим root-процессом `jarvisd`.
//! Одноразовый PIN никогда не пишется в журнал.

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

#[cfg(any(target_os = "linux", test))]
pub(super) fn generate_pin() -> Result<String, String> {
    let mut out = String::with_capacity(10);
    let mut buf = [0u8; 32];
    while out.len() < 10 {
        getrandom::fill(&mut buf).map_err(|e| format!("генерация PIN: {e}"))?;
        for &b in &buf {
            if b < 250 {
                out.push((b'0' + (b % 10)) as char);
                if out.len() == 10 {
                    break;
                }
            }
        }
    }
    Ok(out)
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
    let pin = match generate_pin() {
        Ok(p) => p,
        Err(e) => {
            log::warn!("wifi_ap(max): {e}");
            finish_state(&mgr, Some(e), true).await;
            return;
        }
    };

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
        if sin.write_all(format!("{pin}\n").as_bytes()).await.is_err() || sin.flush().await.is_err() {
            let _ = child.kill().await;
            finish_state(&mgr, Some("Не удалось передать параметры точке доступа".into()), true).await;
            return;
        }
    }

    // Ждём список сетей и READY (до 35 с) или раннюю отмену.
    let mut scan: Vec<ScanEntry> = Vec::new();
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

    // Определяем, назначил ли Android IP для AP (сценарий A: обычно 192.168.43.1),
    // или нужно назначить 192.168.4.1/24 и поднять встроенные DHCP/DNS (сценарий B).
    let detected = parse_ap_iface_ipv4(&read_ip_addr_out().await, prev_sta_ip);
    let (ap_ip, manual_iface) = match detected {
        Some((iface, ip)) => {
            log::info!("wifi_ap(max): Android назначил адрес {ip} на {iface}");
            (ip, None)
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
            (ip, Some(iface))
        }
    };

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let mut tasks: Vec<JoinHandle<()>> = Vec::new();
    let mut bind_err: Option<String> = None;

    if let Some(ref iface) = manual_iface {
        match bind_dhcp_socket_on(iface).await {
            Ok(sock) => tasks.push(tokio::spawn(run_dhcp_server(sock, cancel_rx.clone()))),
            Err(e) => bind_err = Some(e),
        }
        if bind_err.is_none() {
            match tokio::net::UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(ap_ip, 53))).await {
                Ok(sock) => tasks.push(tokio::spawn(run_dns_server(sock, cancel_rx.clone()))),
                Err(e) => bind_err = Some(format!("DNS порт 53 на {ap_ip}: {e}")),
            }
        }
    }

    let portal_port = if bind_err.is_none() {
        match bind_portal_listener(ap_ip).await {
            Ok((listener, port)) => {
                let router = portal_router_on(mgr.clone(), ap_ip, port, false);
                let mut h_cancel = cancel_rx.clone();
                tasks.push(tokio::spawn(async move {
                    let svc = router.into_make_service_with_connect_info::<SocketAddr>();
                    if let Err(e) = axum::serve(listener, svc)
                        .with_graceful_shutdown(async move {
                            while !*h_cancel.borrow() {
                                if h_cancel.changed().await.is_err() {
                                    break;
                                }
                            }
                        })
                        .await
                    {
                        log::warn!("wifi_ap(max): HTTP сервер завершился: {e}");
                    }
                }));
                port
            }
            Err(e) => {
                bind_err = Some(e);
                80
            }
        }
    } else {
        80
    };

    if let Some(e) = bind_err {
        log::warn!("wifi_ap(max): ошибка запуска серверов портала: {e}");
        stop_tasks(Some(cancel_tx), tasks).await;
        if let Some(ref iface) = manual_iface {
            cleanup_manual_net(iface).await;
        }
        if let Some(mut sin) = child_stdin.take() {
            let _ = sin.write_all(b"CANCEL\n").await;
            let _ = sin.flush().await;
        }
        reap_child(&mut child).await;
        finish_state(&mgr, Some(e), true).await;
        return;
    }

    {
        mgr.inner.lock().unwrap().phase = SetupPhase::ApActive;
    }
    log::info!("wifi_ap(max): точка доступа «{AP_SSID}» поднята на {ap_ip}:{portal_port} (сетей: {scan_count})");
    mgr.engine.leds.show(Mode::Bluetooth, "#f59e0b", 65, AP_TIMEOUT);

    {
        let eng = mgr.engine.clone();
        let pin_spoken = pin.clone();
        let _ = tokio::task::spawn_blocking(move || eng.play_wifi_max_ready(&pin_spoken, ap_ip, portal_port)).await;
    }

    let wait_res = tokio::time::timeout(AP_TIMEOUT, &mut req_rx).await;
    let action = match wait_res {
        Ok(Ok(req)) => req,
        Ok(Err(_)) => Request::Cancel,
        Err(_) => {
            log::info!("wifi_ap(max): таймаут 10 минут — возвращаюсь в обычный Wi-Fi");
            Request::Cancel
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
            if let Some(ref iface) = manual_iface {
                cleanup_manual_net(iface).await;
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
            if let Some(ref iface) = manual_iface {
                cleanup_manual_net(iface).await;
            }
            if let Some(mut sin) = child_stdin.take() {
                let _ = sin.write_all(b"CANCEL\n").await;
                let _ = sin.flush().await;
            }
            reap_child(&mut child).await;
            mgr.engine.leds.set(Mode::Off);
            log::info!("wifi_ap(max): точка доступа отключена, восстановлен обычный Wi-Fi");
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
    fn generates_ten_digit_non_constant_pin() {
        let p1 = generate_pin().unwrap();
        let p2 = generate_pin().unwrap();
        assert_eq!(p1.len(), 10);
        assert_eq!(p2.len(), 10);
        assert!(p1.bytes().all(|b| b.is_ascii_digit()));
        assert!(p2.bytes().all(|b| b.is_ascii_digit()));
        assert_ne!(p1, p2);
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
        srv.abort();

        let _ = std::fs::remove_dir_all(dir);
    }
}

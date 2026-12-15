use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct HostSeen {
    pub ip: String,
    pub mac: String,
    pub ssh: &'static str,
}

impl HostSeen {
    pub fn label(&self) -> String {
        let mac = if self.mac.is_empty() { "无 MAC" } else { &self.mac };
        let state = match self.ssh {
            "open" => "SSH 已开放",
            "refused" => "SSH 被拒绝，Windows 上可能还没装 OpenSSH",
            "timeout" => "端口无响应，多半是防火墙或热点隔离",
            other => other,
        };
        format!("{}    {}    {}", self.ip, state, mac)
    }
}

pub const TIMEOUT_HELP: &str = "连不上对方的 22 端口（超时）。\n先在 Windows 上运行安装脚本，它会放行 SSH 和键鼠端口。\n如果脚本跑完仍然超时，就是网络把两台电脑隔开了：手机热点经常这样。请改接到同一个路由器，或用网线把两台机器直接连起来。";

pub fn local_ipv4(peer: Option<&str>) -> String {
    let target = peer.unwrap_or("1.1.1.1");
    let port = if peer.is_some() { 22 } else { 80 };
    let Ok(addr) = target.parse::<IpAddr>() else {
        return "127.0.0.1".into();
    };
    let socket = SocketAddr::new(addr, port);
    let Ok(stream) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return "127.0.0.1".into();
    };
    if stream.connect(socket).is_err() {
        return "127.0.0.1".into();
    }
    stream
        .local_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

pub fn looks_like_hotspot(ip: &str) -> bool {
    ip.starts_with("192.168.43.") || ip.starts_with("192.168.42.")
}

pub fn probe_port(host: &str, port: u16, timeout: Duration) -> &'static str {
    let Ok(addr) = format!("{host}:{port}").parse::<SocketAddr>() else {
        return "timeout";
    };
    match TcpStream::connect_timeout(&addr, timeout) {
        Ok(_) => "open",
        Err(err) if err.kind() == ErrorKind::ConnectionRefused => "refused",
        Err(_) => "timeout",
    }
}

pub fn scan_lan() -> Vec<HostSeen> {
    let me = local_ipv4(None);
    let neighbours = arp_table();
    let prefix = prefix_for(&me);
    let Ok(network) = ipnet(me.parse().unwrap_or(Ipv4Addr::LOCALHOST), prefix) else {
        return Vec::new();
    };
    let mut hosts: Vec<String> = network.into_iter().filter(|ip| ip.to_string() != me).map(|ip| ip.to_string()).collect();
    if hosts.len() > 512 {
        hosts = neighbours.keys().cloned().collect();
    }
    let queue = std::sync::Arc::new(std::sync::Mutex::new(hosts));
    let results = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    std::thread::scope(|scope| {
        for _ in 0..64 {
            let queue = queue.clone();
            let results = results.clone();
            scope.spawn(move || loop {
                let host = queue.lock().ok().and_then(|mut hosts| hosts.pop());
                let Some(host) = host else { break };
                let state = probe_port(&host, 22, Duration::from_millis(350));
                if let Ok(mut rows) = results.lock() {
                    rows.push((host, state));
                }
            });
        }
    });
    let results = results.lock().map(|rows| rows.clone()).unwrap_or_default();
    let mut seen = Vec::new();
    for (host, state) in results {
        let mac = neighbours.get(&host).cloned().unwrap_or_default();
        if state == "timeout" && mac.is_empty() {
            continue;
        }
        seen.push(HostSeen { ip: host, mac, ssh: state });
    }
    seen.sort_by(|a, b| {
        fn rank(state: &str) -> u8 {
            match state {
                "open" => 0,
                "refused" => 1,
                _ => 2,
            }
        }
        rank(a.ssh).cmp(&rank(b.ssh)).then_with(|| {
            let pa: Ipv4Addr = a.ip.parse().unwrap_or(Ipv4Addr::UNSPECIFIED);
            let pb: Ipv4Addr = b.ip.parse().unwrap_or(Ipv4Addr::UNSPECIFIED);
            pa.cmp(&pb)
        })
    });
    seen
}

fn prefix_for(ip: &str) -> u8 {
    let Ok(output) = Command::new("ip").args(["-4", "-o", "addr", "show"]).output() else {
        return 24;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        for token in line.split_whitespace() {
            if let Some((addr, prefix)) = token.split_once('/') {
                if addr == ip {
                    if let Ok(bits) = prefix.parse() {
                        return bits;
                    }
                }
            }
        }
    }
    24
}

fn arp_table() -> std::collections::HashMap<String, String> {
    let Ok(output) = Command::new("ip").args(["-4", "neigh"]).output() else {
        return Default::default();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut found = std::collections::HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(ip) = parts.next() else { continue };
        let mut mac = None;
        let mut state = None;
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if let Some(index) = tokens.iter().position(|item| *item == "lladdr") {
            mac = tokens.get(index + 1).copied();
            state = tokens.last().copied();
        }
        let Some(mac) = mac else { continue };
        let state = state.unwrap_or("").to_ascii_uppercase();
        if state == "FAILED" || state == "INCOMPLETE" {
            continue;
        }
        if ip.parse::<Ipv4Addr>().is_ok() {
            found.insert(ip.to_string(), mac.to_string());
        }
    }
    found
}

fn ipnet(addr: Ipv4Addr, prefix: u8) -> Result<Vec<Ipv4Addr>, ()> {
    if prefix > 32 || prefix < 16 {
        return Err(());
    }
    let ip = u32::from(addr);
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    let network = ip & mask;
    let broadcast = network | !mask;
    let mut hosts = Vec::new();
    let mut current = network.saturating_add(1);
    while current < broadcast {
        hosts.push(Ipv4Addr::from(current));
        current += 1;
    }
    Ok(hosts)
}

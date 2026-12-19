//! Multicast discovery: announce ourselves, hear others, and answer their
//! announcements with a `register` call (or a multicast reply if that fails).

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use super::{Device, Info, PORT, Shared};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);

pub struct Discovery {
    sock: Arc<tokio::net::UdpSocket>,
    shared: Arc<Shared>,
}

pub async fn start(shared: Arc<Shared>) -> Result<Discovery, String> {
    let sock = socket().map_err(|e| format!("multicast: {e}"))?;
    let sock = Arc::new(sock);
    let d = Discovery { sock: sock.clone(), shared: shared.clone() };
    tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
            let Ok(info) = serde_json::from_slice::<Info>(&buf[..n]) else { continue };
            if info.fingerprint == shared.me.fingerprint {
                continue; // our own announcement
            }
            let dev = Device::from_info(&info, from.ip());
            shared.saw(dev.clone());
            if info.announce == Some(true) {
                let (shared, sock) = (shared.clone(), sock.clone());
                tokio::spawn(async move { reply(&shared, &sock, &dev).await });
            }
        }
    });
    Ok(d)
}

impl Discovery {
    pub async fn announce(&self) {
        let mut info = self.shared.me.clone();
        info.announce = Some(true);
        if let Ok(b) = serde_json::to_vec(&info)
            && let Err(e) = self.sock.send_to(&b, (GROUP, PORT)).await
        {
            eprintln!("[cosmic-notch] phone transfer: announce: {e}");
        }
    }
}

/// Tells a device that announced itself about us.
async fn reply(shared: &Shared, sock: &tokio::net::UdpSocket, dev: &Device) {
    let ok = shared
        .http
        .post(dev.url("register"))
        .timeout(std::time::Duration::from_secs(5))
        .json(&shared.me)
        .send()
        .await
        .is_ok_and(|r| r.status().is_success());
    if !ok {
        let mut info = shared.me.clone();
        info.announce = Some(false);
        if let Ok(b) = serde_json::to_vec(&info) {
            let _ = sock.send_to(&b, (GROUP, PORT)).await;
        }
    }
}

/// UDP 53317 on all addresses, shared with any other LocalSend on this
/// computer, in the multicast group.
fn socket() -> std::io::Result<tokio::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    s.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED)?;
    s.set_multicast_loop_v4(true)?; // another LocalSend on this computer hears us
    s.set_nonblocking(true)?;
    tokio::net::UdpSocket::from_std(s.into())
}

//! Nonblocking encrypted camera receiver, serviced by the existing HA connection worker.

use std::io;
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use njorun_app_core::live::VideoStart;

use crate::video_transport::{MAX_DATAGRAM_BYTES, VideoReceiver};

pub(crate) struct Client {
    socket: UdpSocket,
    stream: VideoReceiver,
    hello_counter: u32,
    last_hello: Option<Instant>,
}

impl Client {
    pub(crate) fn open(start: VideoStart) -> io::Result<Self> {
        let remote = (start.host.as_str(), start.port)
            .to_socket_addrs()?
            .find(std::net::SocketAddr::is_ipv4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "no video endpoint"))?;
        let socket = UdpSocket::bind(("0.0.0.0", 0))?;
        socket.connect(remote)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            stream: VideoReceiver::new(start.key),
            hello_counter: 0,
            last_hello: None,
        })
    }

    /// Drain a bounded number of packets and return only the most recent complete JPEG.
    pub(crate) fn tick(&mut self) -> Option<Vec<u8>> {
        if self
            .last_hello
            .is_none_or(|sent| sent.elapsed() >= Duration::from_secs(1))
        {
            self.hello_counter = self.hello_counter.checked_add(1)?;
            let hello = self.stream.hello(self.hello_counter);
            let _ = self.socket.send(&hello);
            self.last_hello = Some(Instant::now());
        }
        let mut recent = None;
        let mut packet = [0; MAX_DATAGRAM_BYTES + 1];
        for _ in 0..64 {
            let Ok(length) = self.socket.recv(&mut packet) else {
                break;
            };
            if let Some(frame) = self.stream.receive(&packet[..length]) {
                recent = Some(frame);
            }
        }
        recent
    }
}

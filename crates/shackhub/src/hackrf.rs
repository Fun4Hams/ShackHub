// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads a HackRF One over USB and speaks `rtl_tcp` for it: to ShackHub itself,
//! or with `shackhub hackrf` to a ShackHub on another computer. It only
//! receives; the requests are in `shackhub_core::hackrf`.

use nusb::transfer::{Bulk, ControlIn, ControlOut, ControlType, In, Recipient};
use nusb::MaybeFuture;
use shackhub_core::hackrf::{self, Request};
use shackhub_core::rtl_tcp::HACKRF;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// Reads that wait for the device, and their size: 50 ms at the highest rate.
const READS: usize = 8;
const READ: usize = 256 * 1024;
/// Reads that wait for the network. More are left out.
const WAITING: usize = 16;
/// How long a control request may take.
const LIMIT: Duration = Duration::from_secs(1);

/// A HackRF, or one that a test makes up.
pub trait Device: Send + 'static {
    fn ask(&mut self, r: &Request) -> Result<(), String>;
    /// The next samples, or none if there are none for a moment.
    fn next(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, String>;
}

struct Usb {
    interface: nusb::Interface,
    samples: nusb::Endpoint<Bulk, In>,
}

/// What can be done about an error with the device.
fn hint() -> &'static str {
    if cfg!(windows) {
        ". Does another program use it? If not, install the WinUSB driver for it with Zadig"
    } else if cfg!(target_os = "linux") {
        ". Does another program use it? If not, this user may not use it: see the handbook for the udev rule"
    } else {
        ". Does another program use it?"
    }
}

impl Usb {
    /// Takes a moment.
    fn open() -> Result<Usb, String> {
        let all = nusb::list_devices().wait();
        let found = all
            .map_err(|e| format!("cannot look for USB devices: {e}"))?
            .find(|d| d.vendor_id() == hackrf::VENDOR && hackrf::PRODUCTS.contains(&d.product_id()))
            .ok_or("no HackRF found on USB. Is it plugged in and switched on?")?;
        let fail = |e: nusb::Error| format!("cannot use the HackRF: {e}{}", hint());
        let device = found.open().wait().map_err(fail)?;
        let interface = device.detach_and_claim_interface(0).wait();
        let interface = interface.map_err(fail)?;
        let samples = interface.endpoint(hackrf::SAMPLES).map_err(fail)?;
        Ok(Usb { interface, samples })
    }
}

impl Device for Usb {
    fn ask(&mut self, r: &Request) -> Result<(), String> {
        let (control_type, recipient) = (ControlType::Vendor, Recipient::Device);
        let done = if r.answers {
            let ask = ControlIn {
                control_type,
                recipient,
                request: r.request,
                value: r.value,
                index: r.index,
                length: 1,
            };
            let answer = self.interface.control_in(ask, LIMIT).wait();
            answer.map(|a| a.first() != Some(&0))
        } else {
            let ask = ControlOut {
                control_type,
                recipient,
                request: r.request,
                value: r.value,
                index: r.index,
                data: &r.data,
            };
            self.interface.control_out(ask, LIMIT).wait().map(|_| true)
        };
        match done {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("the HackRF refused request {}", r.request)),
            Err(e) => Err(format!("the HackRF does not answer: {e}")),
        }
    }

    fn next(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, String> {
        while self.samples.pending() < READS {
            let b = self.samples.allocate(READ);
            self.samples.submit(b);
        }
        let Some(done) = self.samples.wait_next_complete(wait) else {
            return Ok(None);
        };
        done.status
            .map_err(|e| format!("the HackRF stopped sending: {e}"))?;
        let samples = done.buffer.to_vec();
        self.samples.submit(done.buffer);
        Ok(Some(samples))
    }
}

/// Between the device and the connection, on a thread of its own. It ends when
/// nobody sends commands any more.
fn pump(
    device: &mut impl Device,
    commands: Receiver<(u8, u32)>,
    out: mpsc::Sender<Vec<u8>>,
) -> Result<(), String> {
    for r in hackrf::quiet() {
        device.ask(&r)?;
    }
    let mut on = false;
    loop {
        loop {
            // Nothing to do before it knows its sample rate.
            let next = if on {
                commands.try_recv()
            } else {
                commands.recv().map_err(|_| TryRecvError::Disconnected)
            };
            let (what, value) = match next {
                Ok(c) => c,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            };
            for r in hackrf::requests(what, value) {
                device.ask(&r)?;
            }
            if what == 2 && !on {
                device.ask(&hackrf::receive())?;
                on = true;
            }
        }
        if let Some(mut samples) = device.next(Duration::from_millis(50))? {
            hackrf::unsigned(&mut samples);
            if let Err(mpsc::error::TrySendError::Closed(_)) = out.try_send(samples) {
                return Ok(());
            }
        }
    }
}

/// Be an `rtl_tcp` server on `stream` until the other side has gone.
pub async fn serve(
    mut device: impl Device,
    stream: impl AsyncRead + AsyncWrite + Send,
) -> Result<(), String> {
    let (mut r, mut w) = tokio::io::split(stream);
    let mut hello = *b"RTL0\0\0\0\0\0\0\0\0";
    hello[4..8].copy_from_slice(&HACKRF.to_be_bytes());
    let (tx, commands) = std::sync::mpsc::channel();
    let (out, mut samples) = mpsc::channel::<Vec<u8>>(WAITING);
    let thread = tokio::task::spawn_blocking(move || {
        let end = pump(&mut device, commands, out);
        for r in hackrf::quiet() {
            let _ = device.ask(&r);
        }
        end
    });
    let read = async move {
        let mut b = [0u8; 5];
        while r.read_exact(&mut b).await.is_ok() {
            let value = u32::from_be_bytes([b[1], b[2], b[3], b[4]]);
            if tx.send((b[0], value)).is_err() {
                break;
            }
        }
    };
    let write = async move {
        if w.write_all(&hello).await.is_err() {
            return;
        }
        while let Some(s) = samples.recv().await {
            if w.write_all(&s).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = read => {}
        _ = write => {}
    }
    thread.await.unwrap_or_else(|e| Err(e.to_string()))
}

/// The HackRF on this computer. A connection that has just ended may still hold
/// it for a moment.
async fn open() -> Result<Usb, String> {
    let until = Instant::now() + Duration::from_millis(1500);
    loop {
        let device = tokio::task::spawn_blocking(Usb::open).await;
        match device.unwrap_or_else(|e| Err(e.to_string())) {
            Err(e) if e.starts_with("no HackRF") || Instant::now() > until => return Err(e),
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            Ok(d) => return Ok(d),
        }
    }
}

/// A connection to the HackRF on this computer.
pub async fn local() -> Result<tokio::io::DuplexStream, String> {
    let device = open().await?;
    let (here, there) = tokio::io::duplex(2 * READ);
    tokio::spawn(async move {
        if let Err(e) = serve(device, there).await {
            eprintln!("{e}");
        }
    });
    Ok(here)
}

/// `shackhub hackrf`: one connection after the other.
pub async fn server(listen: &str) -> anyhow::Result<()> {
    let listener = TcpListener::bind(listen).await?;
    match open().await {
        Ok(_) => println!("HackRF found"),
        Err(e) => println!("{e}"),
    }
    println!(
        "Waiting for ShackHub at {}. Ctrl+C ends it.",
        listener.local_addr()?
    );
    loop {
        let (stream, from) = listener.accept().await?;
        let _ = stream.set_nodelay(true);
        println!("{from} connected");
        let end = match open().await {
            Ok(device) => serve(device, stream).await,
            Err(e) => Err(e),
        };
        match end {
            Ok(()) => println!("{from} disconnected"),
            Err(e) => println!("{from} disconnected: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Sends a constant, and writes down what it is asked.
    struct Fake(Arc<Mutex<Vec<Request>>>);

    impl Device for Fake {
        fn ask(&mut self, r: &Request) -> Result<(), String> {
            self.0.lock().unwrap().push(r.clone());
            Ok(())
        }

        fn next(&mut self, _: Duration) -> Result<Option<Vec<u8>>, String> {
            std::thread::sleep(Duration::from_millis(1));
            Ok(Some(vec![0x90; 4000]))
        }
    }

    #[tokio::test]
    async fn looks_like_rtl_tcp_and_is_left_quiet() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (mut here, there) = tokio::io::duplex(10_000);
        let end = tokio::spawn(serve(Fake(asked.clone()), there));
        let mut b = [0; 12];
        here.read_exact(&mut b).await.unwrap();
        assert_eq!(shackhub_core::rtl_tcp::hello(&b), Some("HackRF"));
        let quiet = hackrf::quiet();
        // Rate 9.6 MHz, 24 dB and 7.1 MHz.
        for c in [
            [2, 0, 0x92, 0x7c, 0],
            [4, 0, 0, 0, 240],
            [1, 0, 0x6c, 0x56, 0x60],
        ] {
            here.write_all(&c).await.unwrap();
        }
        let mut b = vec![0; 40_000];
        here.read_exact(&mut b).await.unwrap();
        assert!(b.iter().all(|x| *x == 0x10));
        // The commands may come after the first samples.
        while asked.lock().unwrap().len() < 9 {
            here.read_exact(&mut b).await.unwrap();
        }
        drop(here);
        end.await.unwrap().unwrap();
        let asked = asked.lock().unwrap();
        let mut want = quiet.clone();
        want.extend(hackrf::requests(2, 9_600_000));
        want.push(hackrf::receive());
        want.extend(hackrf::requests(4, 240));
        want.extend(hackrf::requests(1, 7_100_000));
        want.extend(quiet);
        assert_eq!(*asked, want);
    }
}

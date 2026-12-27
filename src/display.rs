//! LM360 protocol flow and phase-locked 100 ms panel pacing.

use crate::protocol::{self, FRAME_BYTES};
use crate::usb::WinUsbDevice;
use std::io;
use std::time::{Duration, Instant};

const FRAME_PERIOD: Duration = Duration::from_millis(100);

pub struct Display {
    usb: Option<WinUsbDevice>,
    send_phase: Option<Instant>,
}

impl Display {
    pub fn new() -> Self {
        Self {
            usb: None,
            send_phase: None,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.usb.is_some()
    }

    pub fn connect(&mut self) -> io::Result<()> {
        if self.usb.is_none() {
            self.usb = Some(WinUsbDevice::open()?);
        }
        Ok(())
    }

    pub fn disconnect(&mut self) {
        self.usb = None;
    }

    /// Header and pixels are deliberately two separate bulk writes.
    pub fn send_frame(&self, frame: &[u8]) -> io::Result<()> {
        if frame.len() != FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("frame is {} bytes, expected {FRAME_BYTES}", frame.len()),
            ));
        }
        let usb = self.usb.as_ref().ok_or_else(not_connected)?;
        usb.write(protocol::BULK_OUT_PIPE, &protocol::FRAME_HEADER)?;
        usb.write(protocol::BULK_OUT_PIPE, frame)
    }

    pub fn brightness_up(&self) -> io::Result<()> {
        self.command(&protocol::BRIGHTNESS_UP)
    }

    pub fn brightness_down(&self) -> io::Result<()> {
        self.command(&protocol::BRIGHTNESS_DOWN)
    }

    /// Sends the CPU temperature to the firmware ZEN screen.
    pub fn zen(&self, degrees: f32) -> io::Result<()> {
        self.command(&protocol::zen_packet(degrees))
    }

    fn command(&self, packet: &[u8]) -> io::Result<()> {
        self.usb
            .as_ref()
            .ok_or_else(not_connected)?
            .write(protocol::BULK_OUT_PIPE, packet)
    }

    /// Sleep toward the previous planned send start + 100 ms, then re-anchor if
    /// USB work ever overruns the period. No busy-spin or timer-resolution change.
    pub fn wait_for_next_frame(&mut self, send_started: Instant) {
        let earliest = self
            .send_phase
            .map(|phase| phase + FRAME_PERIOD)
            .unwrap_or(send_started);

        if earliest > send_started {
            let now = Instant::now();
            if earliest > now + Duration::from_millis(1) {
                std::thread::sleep(earliest - now - Duration::from_millis(1));
            }
        }
        self.send_phase = Some(earliest.max(send_started));
    }
}

fn not_connected() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "panel is not connected")
}

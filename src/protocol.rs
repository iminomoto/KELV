//! DeepCool LM-Series wire constants and CRC-16/XMODEM commands.

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 240;
pub const FRAME_BYTES: usize = WIDTH * HEIGHT * 2;
pub const BULK_OUT_PIPE: u8 = 0x01;

/// start_file_download(1): 320*240*2 bytes, firmware period 300 ms.
pub const FRAME_HEADER: [u8; 13] = [
    0xAA, 0x08, 0x00, 0x00, 0x01, 0x00, 0x58, 0x02, 0x00, 0x2C, 0x01, 0xBC, 0x11,
];

pub const BRIGHTNESS_UP: [u8; 9] = [0xAA, 0x04, 0x00, 0x06, 0x03, 0x61, 0x00, 0xD2, 0x46];
pub const BRIGHTNESS_DOWN: [u8; 9] = [0xAA, 0x04, 0x00, 0x06, 0x03, 0x1D, 0x00, 0xE6, 0x0B];

/// CRC-16/XMODEM: poly 0x1021, initial value zero, MSB first.
pub fn crc16_xmodem(payload: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in payload {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// AA + payload length (u16 LE) + payload + CRC (u16 LE).
pub fn command_packet(payload: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(payload.len() + 5);
    packet.push(0xAA);
    packet.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    packet.extend_from_slice(payload);
    packet.extend_from_slice(&crc16_xmodem(payload).to_le_bytes());
    packet
}

/// Firmware ZEN screen command. The integer part is what the panel displays.
/// Exercised by `--self-test` and protocol unit tests (the tray renders the
/// Zen view in software without sending this command).
pub fn zen_packet(degrees: f32) -> Vec<u8> {
    let degrees = if degrees.is_finite() {
        degrees.max(0.0)
    } else {
        0.0
    };
    let whole = degrees as u16;
    let frac = ((degrees - whole as f32) * 100.0).round().clamp(0.0, 99.0) as u8;
    command_packet(&[0x03, whole as u8, (whole >> 8) as u8, frac])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_live_verified_packets() {
        assert_eq!(crc16_xmodem(&[0x06, 0x03, 0x61, 0x00]), 0x46D2);
        assert_eq!(crc16_xmodem(&[0x06, 0x03, 0x1D, 0x00]), 0x0BE6);
        assert_eq!(
            crc16_xmodem(&[0x00, 0x01, 0x00, 0x58, 0x02, 0x00, 0x2C, 0x01]),
            0x11BC
        );
        assert_eq!(crc16_xmodem(&[0x09]), 0x9129);
    }

    #[test]
    fn command_envelope_matches_reference() {
        assert_eq!(command_packet(&[0x06, 0x03, 0x61, 0x00]), BRIGHTNESS_UP);
        assert_eq!(command_packet(&[0x06, 0x03, 0x1D, 0x00]), BRIGHTNESS_DOWN);
        assert_eq!(
            command_packet(&[0x00, 0x01, 0x00, 0x58, 0x02, 0x00, 0x2C, 0x01]),
            FRAME_HEADER
        );
    }

    #[test]
    fn zen_packet_has_expected_shape() {
        assert_eq!(zen_packet(55.5).len(), 9);
        assert_eq!(&zen_packet(55.5)[3..7], &[0x03, 55, 0, 50]);
        assert_eq!(&zen_packet(56.0)[3..7], &[0x03, 56, 0, 0]);
        assert_eq!(&zen_packet(f32::NAN)[3..7], &[0x03, 0, 0, 0]);
        assert_eq!(zen_packet(56.0), command_packet(&[0x03, 56, 0, 0]));
    }
}

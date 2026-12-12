//! Pure HID payload encoding for the JONSBO TH-240 water-block display (VID 0x5131, PID 0x2007).
//!
//! Each Windows HID write sends Report ID `0x00` followed by a 64-byte payload built here.
//! Layout verified against `JONSBO PC Monitor` (`SendData2` / `GetPCParam` / `send_usb_data`):
//! - `payload[0] = CPU temp integer` (also placed at `payload[3]`)
//! - `payload[1] = 0x01`, `payload[2] = 0x02` (live telemetry header)
//! - `payload[3] = CPU temp integer` (clamped to `0..=99` for the 2-digit TH-240 display)
//! - `payload[4] = CPU temp fractional * 100`
//! - `payload[5] = 0x00` (Celsius)
//! - `payload[25..33] = local clock (year/100, year%100, month, day, hour, minute, second, weekday)`

/// Length of the JONSBO HID data payload (excluding the leading Report ID byte).
pub const PAYLOAD_LEN: usize = 64;

/// Local date/time fields sent alongside telemetry (`weekday`: 0 = Sunday).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub weekday: u8,
}

/// Encodes a Celsius CPU temperature reading (2-digit display `0..=99`) and local clock
/// into a 64-byte TH-240 telemetry payload.
///
/// Non-finite (`NaN`/`inf`) temperatures leave the temperature bytes at `0`.
pub fn build_temp_packet(buf: &mut [u8; PAYLOAD_LEN], celsius: f64, clock: &Clock) {
    buf.fill(0);
    buf[1] = 0x01;
    buf[2] = 0x02;

    if celsius.is_finite() {
        let clamped = celsius.clamp(0.0, 99.99);
        let hundredths = (clamped * 100.0).round() as u32;
        let whole = (hundredths / 100).min(99) as u8;
        let frac = (hundredths % 100) as u8;

        buf[0] = whole;
        buf[3] = whole;
        buf[4] = frac;
    }

    buf[25] = (clock.year / 100).min(255) as u8;
    buf[26] = (clock.year % 100) as u8;
    buf[27] = clock.month;
    buf[28] = clock.day;
    buf[29] = clock.hour;
    buf[30] = clock.minute;
    buf[31] = clock.second;
    buf[32] = clock.weekday;
}

/// Encodes the screen idle/off command sent when the monitor exits cleanly.
pub fn build_off_packet(buf: &mut [u8; PAYLOAD_LEN]) {
    buf.fill(0);
    buf[1] = 0x0F;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_celsius_integer_fraction_and_clock() {
        let mut pkt = [0xFFu8; PAYLOAD_LEN];
        let clock = Clock {
            year: 2026,
            month: 12,
            day: 12,
            hour: 11,
            minute: 30,
            second: 45,
            weekday: 6,
        };
        build_temp_packet(&mut pkt, 61.25, &clock);

        assert_eq!(&pkt[0..6], &[61, 0x01, 0x02, 61, 25, 0]);
        assert_eq!(&pkt[25..33], &[20, 26, 12, 12, 11, 30, 45, 6]);
        assert!(pkt[6..25].iter().all(|&b| b == 0));
        assert!(pkt[33..].iter().all(|&b| b == 0));
    }

    #[test]
    fn clamps_to_two_digits_and_carries_rounding() {
        let mut pkt = [0u8; PAYLOAD_LEN];
        build_temp_packet(&mut pkt, 59.996, &Clock::default());
        assert_eq!(pkt[0], 60);
        assert_eq!(&pkt[3..6], &[60, 0, 0]);

        build_temp_packet(&mut pkt, 105.0, &Clock::default());
        assert_eq!(pkt[0], 99);
        assert_eq!(&pkt[3..6], &[99, 99, 0]);
    }

    #[test]
    fn handles_nan_and_negative_clamping() {
        let mut pkt = [0u8; PAYLOAD_LEN];
        build_temp_packet(&mut pkt, f64::NAN, &Clock::default());
        assert_eq!(&pkt[0..6], &[0, 0x01, 0x02, 0, 0, 0]);

        build_temp_packet(&mut pkt, -15.0, &Clock::default());
        assert_eq!(pkt[0], 0);
        assert_eq!(&pkt[3..6], &[0, 0, 0]);
    }

    #[test]
    fn encodes_off_packet_cleanly() {
        let mut pkt = [0xAAu8; PAYLOAD_LEN];
        build_off_packet(&mut pkt);
        assert_eq!(pkt[1], 0x0F);
        assert!(pkt.iter().enumerate().all(|(idx, &b)| idx == 1 || b == 0));
    }
}

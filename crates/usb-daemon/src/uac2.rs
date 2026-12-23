use shared_ipc::SUPPORTED_SAMPLE_RATES;
use windows::Win32::Devices::Usb::WINUSB_SETUP_PACKET;

use crate::error::DaemonError;
use crate::winusb_dev::WinUsbDevice;

// UAC2 bRequest codes
pub const UAC2_CS_CUR: u8 = 0x01;
pub const UAC2_CS_RANGE: u8 = 0x02;

// USB bmRequestType for Class-specific Interface requests
pub const BM_REQ_CLASS_IF_OUT: u8 = 0x21;
pub const BM_REQ_CLASS_IF_IN: u8 = 0xA1;

// UAC2 Feature Unit Control Selectors
pub const FU_MUTE_CONTROL: u8 = 0x01;
pub const FU_VOLUME_CONTROL: u8 = 0x02;

// UAC2 Clock Source Control Selectors
pub const CS_SAM_FREQ_CONTROL: u8 = 0x01;

// PreSonus AudioBox 44VSL UAC2 Unit IDs (Reference: github.com/grisuno/VSL-DSP)
pub const UNIT_CLOCK_SOURCE: u8 = 0x28; // 40
pub const UNIT_PLAYBACK: u8 = 0x0A;     // 10 (Line Out 1-4)
pub const UNIT_CAPTURE: u8 = 0x0B;      // 11 (Mic/Inst/Line In 1-4)
pub const UNIT_MAIN_OUT: u8 = 0x0C;     // 12 (Main L/R Master)
pub const UNIT_PHONES: u8 = 0x0D;       // 13 (Headphones)
pub const UNIT_MIXER: u8 = 0x0E;        // 14 (Inputs <-> VSL Blend)

/// Vendor floor in dB (-144.0 dB, linear 6.309573e-08).
pub const VSL_DB_NEG_INF: f64 = -144.0;
/// UAC2 silent sentinel value (-inf dB, 0x8000 in 16-bit two's complement).
pub const UAC2_GAIN_SILENCE: i16 = i16::MIN; // -32768
/// Minimum finite Q8 gain value (-127.996 dB).
pub const VSL_GAIN_MIN_Q8: i16 = i16::MIN + 1; // -32767

/// Converts dB to 16-bit signed Q8 fixed-point (`1/256 dB` per step).
/// Values at or below `VSL_DB_NEG_INF` (-144.0 dB) map to `UAC2_GAIN_SILENCE` (`0x8000`).
#[inline]
pub fn db_to_vsl_gain(db: f64) -> i16 {
    if !db.is_finite() || db <= VSL_DB_NEG_INF {
        return UAC2_GAIN_SILENCE;
    }
    let scaled = (db * 256.0).round();
    scaled.clamp(VSL_GAIN_MIN_Q8 as f64, i16::MAX as f64) as i16
}

/// Converts 16-bit signed Q8 fixed-point (`1/256 dB` per step) to dB.
#[inline]
pub fn vsl_gain_to_db(raw: i16) -> f64 {
    if raw == UAC2_GAIN_SILENCE {
        return VSL_DB_NEG_INF;
    }
    (raw as f64) / 256.0
}

/// Converts linear amplitude `[0.0, ...]` to dB, clamping at `VSL_DB_NEG_INF`.
#[inline]
pub fn linear_to_db(linear: f64) -> f64 {
    if linear <= 6.309_573e-8 {
        VSL_DB_NEG_INF
    } else {
        (20.0 * linear.log10()).max(VSL_DB_NEG_INF)
    }
}

/// Converts dB to linear amplitude, returning `0.0` at or below `VSL_DB_NEG_INF`.
#[inline]
pub fn db_to_linear(db: f64) -> f64 {
    if !db.is_finite() || db <= VSL_DB_NEG_INF {
        0.0
    } else {
        10.0_f64.powf(db / 20.0)
    }
}

/// Performs UAC2 `SET_CUR` on a Feature Unit volume control (`1/256 dB` Q8).
pub fn set_cur_volume(
    dev: &WinUsbDevice,
    unit_id: u8,
    channel: u8,
    gain_q8: i16,
) -> Result<(), DaemonError> {
    let mut payload = gain_q8.to_le_bytes();
    let setup = WINUSB_SETUP_PACKET {
        RequestType: BM_REQ_CLASS_IF_OUT,
        Request: UAC2_CS_CUR,
        Value: ((FU_VOLUME_CONTROL as u16) << 8) | (channel as u16),
        Index: (unit_id as u16) << 8, // Audio Control interface 0
        Length: payload.len() as u16,
    };
    let written = dev.control_transfer(setup, Some(&mut payload))?;
    if written as usize != payload.len() {
        return Err(DaemonError::InvalidTransferLength {
            expected: payload.len(),
            actual: written,
        });
    }
    Ok(())
}

/// Performs UAC2 `GET_CUR` on a Feature Unit volume control (`1/256 dB` Q8).
pub fn get_cur_volume(
    dev: &WinUsbDevice,
    unit_id: u8,
    channel: u8,
) -> Result<i16, DaemonError> {
    let mut payload = [0u8; 2];
    let setup = WINUSB_SETUP_PACKET {
        RequestType: BM_REQ_CLASS_IF_IN,
        Request: UAC2_CS_CUR,
        Value: ((FU_VOLUME_CONTROL as u16) << 8) | (channel as u16),
        Index: (unit_id as u16) << 8,
        Length: payload.len() as u16,
    };
    let read = dev.control_transfer(setup, Some(&mut payload))?;
    if read as usize != payload.len() {
        return Err(DaemonError::InvalidTransferLength {
            expected: payload.len(),
            actual: read,
        });
    }
    Ok(i16::from_le_bytes(payload))
}

/// Performs UAC2 `SET_CUR` on a Feature Unit mute control.
pub fn set_cur_mute(
    dev: &WinUsbDevice,
    unit_id: u8,
    channel: u8,
    muted: bool,
) -> Result<(), DaemonError> {
    let mut payload = [u8::from(muted)];
    let setup = WINUSB_SETUP_PACKET {
        RequestType: BM_REQ_CLASS_IF_OUT,
        Request: UAC2_CS_CUR,
        Value: ((FU_MUTE_CONTROL as u16) << 8) | (channel as u16),
        Index: (unit_id as u16) << 8,
        Length: payload.len() as u16,
    };
    let written = dev.control_transfer(setup, Some(&mut payload))?;
    if written as usize != payload.len() {
        return Err(DaemonError::InvalidTransferLength {
            expected: payload.len(),
            actual: written,
        });
    }
    Ok(())
}

/// Sets the UAC2 Clock Source sample rate (`44100`, `48000`, `88200`, `96000`).
pub fn set_sample_rate(
    dev: &WinUsbDevice,
    clock_id: u8,
    sample_rate: u32,
) -> Result<(), DaemonError> {
    if !SUPPORTED_SAMPLE_RATES.contains(&sample_rate) {
        return Err(DaemonError::UnsupportedSampleRate(sample_rate));
    }
    let mut payload = sample_rate.to_le_bytes();
    let setup = WINUSB_SETUP_PACKET {
        RequestType: BM_REQ_CLASS_IF_OUT,
        Request: UAC2_CS_CUR,
        Value: (CS_SAM_FREQ_CONTROL as u16) << 8,
        Index: (clock_id as u16) << 8,
        Length: payload.len() as u16,
    };
    let written = dev.control_transfer(setup, Some(&mut payload))?;
    if written as usize != payload.len() {
        return Err(DaemonError::InvalidTransferLength {
            expected: payload.len(),
            actual: written,
        });
    }
    Ok(())
}

/// Reads the current UAC2 Clock Source sample rate.
pub fn get_sample_rate(dev: &WinUsbDevice, clock_id: u8) -> Result<u32, DaemonError> {
    let mut payload = [0u8; 4];
    let setup = WINUSB_SETUP_PACKET {
        RequestType: BM_REQ_CLASS_IF_IN,
        Request: UAC2_CS_CUR,
        Value: (CS_SAM_FREQ_CONTROL as u16) << 8,
        Index: (clock_id as u16) << 8,
        Length: payload.len() as u16,
    };
    let read = dev.control_transfer(setup, Some(&mut payload))?;
    if read as usize != payload.len() {
        return Err(DaemonError::InvalidTransferLength {
            expected: payload.len(),
            actual: read,
        });
    }
    Ok(u32::from_le_bytes(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_encoding_q8_roundtrip() {
        assert_eq!(db_to_vsl_gain(0.0), 0);
        assert_eq!(vsl_gain_to_db(0), 0.0);

        assert_eq!(db_to_vsl_gain(-6.0), -1536);
        assert!((vsl_gain_to_db(-1536) - (-6.0)).abs() < 1e-6);

        assert_eq!(db_to_vsl_gain(6.5), 1664);
        assert!((vsl_gain_to_db(1664) - 6.5).abs() < 1e-6);

        assert_eq!(db_to_vsl_gain(-144.0), UAC2_GAIN_SILENCE);
        assert_eq!(db_to_vsl_gain(-200.0), UAC2_GAIN_SILENCE);
        assert_eq!(vsl_gain_to_db(UAC2_GAIN_SILENCE), VSL_DB_NEG_INF);
        assert_eq!(linear_to_db(6.309_573e-8), VSL_DB_NEG_INF);
    }
}

//! Codificador AAC-LC. Misma API que el de AudioToolbox en macOS.
//!
//! Todavía sin implementar en Linux (fase 5 del plan): `new` falla con el
//! mismo código que AudioToolbox da a un formato no soportado, y el motor
//! sigue sin audio.

/// `kAudioConverterErr_FormatNotSupported` ('fmt?').
const FORMAT_NOT_SUPPORTED: i32 = 0x666d_743f;

pub struct AacEncoder {
    _private: (),
}

impl AacEncoder {
    pub fn new(
        _sample_rate: u32,
        _output_rate: u32,
        _channels: u32,
        _frames_per_packet: u32,
        _bitrate_bps: u32,
    ) -> Result<Self, i32> {
        log::warn!("AAC todavía no disponible en Linux: emisión sin audio");
        Err(FORMAT_NOT_SUPPORTED)
    }

    pub fn leading_frames(&self) -> u32 {
        0
    }

    pub fn encode(&mut self, _pcm: &[f32]) -> Result<Option<&[u8]>, i32> {
        Err(FORMAT_NOT_SUPPORTED)
    }

    pub fn reset(&mut self) {}
}

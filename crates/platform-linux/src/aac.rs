//! Codificador AAC-LC. Misma API que el de AudioToolbox en macOS.
//!
//! En Linux es GStreamer: `voaacenc` (VisualOn, licencia Apache 2.0), con
//! `audioresample` delante cuando un destino pide otra frecuencia. El PCM entra
//! en bloques de `frames_per_packet` frames f32 intercalados; sale AAC crudo
//! (sin cabecera ADTS), un paquete por bloque, que es lo que espera FLV.
//!
//! GStreamer codifica en su propio hilo: `encode` entrega el bloque y devuelve
//! el paquete más antiguo que ya esté listo (o ninguno todavía). El mezclador
//! lleva la cuenta de bloques entregados frente a paquetes recibidos, así que
//! ese desfase se tiene en cuenta en los tiempos igual que el de AudioToolbox.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::collections::VecDeque;

/// Código de error genérico (AudioToolbox da `OSStatus`; aquí no hay más detalle).
const FAILED: i32 = -1;

pub struct AacEncoder {
    pipeline: gst::Pipeline,
    src: gst_app::AppSrc,
    sink: gst_app::AppSink,
    sample_rate: u32,
    channels: u32,
    frames_per_packet: u32,
    /// Frames entregados, para el PTS de cada bloque.
    frames_in: u64,
    ready: VecDeque<Vec<u8>>,
    current: Vec<u8>,
    params: (u32, u32),
}

impl AacEncoder {
    /// `frames_per_packet` es el tamaño de bloque de `encode` (1024 en AAC-LC).
    /// Si `output_rate` no es `sample_rate`, se convierte la frecuencia.
    pub fn new(
        sample_rate: u32,
        output_rate: u32,
        channels: u32,
        frames_per_packet: u32,
        bitrate_bps: u32,
    ) -> Result<Self, i32> {
        if !(8_000..=384_000).contains(&sample_rate)
            || !(8_000..=96_000).contains(&output_rate)
            || !(1..=8).contains(&channels)
            || !(1..=4096).contains(&frames_per_packet)
        {
            return Err(-50); // paramErr, como en macOS
        }
        if gst::init().is_err() || gst::ElementFactory::find("voaacenc").is_none() {
            log::error!("Sin codificador AAC: instala gstreamer1.0-plugins-bad (voaacenc)");
            return Err(FAILED);
        }
        let description = format!(
            "appsrc name=src format=time max-bytes=0 \
               caps=audio/x-raw,format=F32LE,layout=interleaved,rate={sample_rate},channels={channels} ! \
             audioconvert ! audioresample ! audio/x-raw,rate={output_rate},channels={channels} ! \
             voaacenc bitrate={bitrate_bps} ! audio/mpeg,mpegversion=4,stream-format=raw ! \
             appsink name=sink sync=false"
        );
        let pipeline = gst::parse::launch(&description)
            .ok()
            .and_then(|p| p.downcast::<gst::Pipeline>().ok())
            .ok_or(FAILED)?;
        let src = pipeline.by_name("src").and_then(|e| e.downcast::<gst_app::AppSrc>().ok()).ok_or(FAILED)?;
        let sink = pipeline.by_name("sink").and_then(|e| e.downcast::<gst_app::AppSink>().ok()).ok_or(FAILED)?;
        pipeline.set_state(gst::State::Playing).map_err(|_| FAILED)?;
        Ok(Self {
            pipeline,
            src,
            sink,
            sample_rate,
            channels,
            frames_per_packet,
            frames_in: 0,
            ready: VecDeque::new(),
            current: Vec::new(),
            params: (output_rate, bitrate_bps),
        })
    }

    /// Muestras de retardo propio del codificador antes del primer paquete.
    /// El desfase de GStreamer ya lo cuenta el mezclador (bloques frente a paquetes).
    pub fn leading_frames(&self) -> u32 {
        0
    }

    pub fn encode(&mut self, pcm: &[f32]) -> Result<Option<&[u8]>, i32> {
        if pcm.len() != (self.frames_per_packet * self.channels) as usize {
            return Err(-50);
        }
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut buffer = gst::Buffer::from_mut_slice(bytes);
        if let Some(b) = buffer.get_mut() {
            let ns = |frames: u64| frames * 1_000_000_000 / u64::from(self.sample_rate);
            b.set_pts(gst::ClockTime::from_nseconds(ns(self.frames_in)));
            b.set_duration(gst::ClockTime::from_nseconds(ns(u64::from(self.frames_per_packet))));
        }
        self.frames_in += u64::from(self.frames_per_packet);
        self.src.push_buffer(buffer).map_err(|_| FAILED)?;
        while let Some(sample) = self.sink.try_pull_sample(gst::ClockTime::ZERO) {
            if let Some(map) = sample.buffer().and_then(|b| b.map_readable().ok()) {
                self.ready.push_back(map.as_slice().to_vec());
            }
        }
        match self.ready.pop_front() {
            Some(packet) => {
                self.current = packet;
                Ok(Some(&self.current))
            }
            None => Ok(None),
        }
    }

    /// Empieza de cero: lo que estaba dentro del codificador se pierde.
    pub fn reset(&mut self) {
        let (output_rate, bitrate) = self.params;
        match Self::new(self.sample_rate, output_rate, self.channels, self.frames_per_packet, bitrate) {
            Ok(fresh) => *self = fresh,
            Err(_) => {
                self.ready.clear();
                log::warn!("No se pudo reiniciar el codificador AAC");
            }
        }
    }
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

//! Bitrate dinámico: decide cuánto bajar (y cuándo volver a subir) según lo
//! llenas que están las colas de los destinos. Lo usan los dos motores.

use super::output::QueueSample;
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub(super) const ADAPT_INTERVAL: Duration = Duration::from_millis(250);

pub(super) struct Governor {
    target: u32,
    minimum: u32,
    last_sample: Option<Instant>,
    last_change: Option<Instant>,
    calm_since: Option<Instant>,
    previous: HashMap<u64, QueueSample>,
}

impl Governor {
    pub(super) fn new(target: u32, tracks: usize) -> Self {
        let minimum = (tracks as u32 * 100).max(300).min(target);
        Self { target, minimum, last_sample: None, last_change: None, calm_since: None, previous: HashMap::new() }
    }

    /// No volver a subir por encima de `max`.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(super) fn limit(&mut self, max: u32) {
        self.target = self.target.min(max);
        self.minimum = self.minimum.min(self.target);
    }

    /// Con varios destinos manda el más sano: si la subida no da abasto se
    /// saturan todos y se baja; si sólo uno va lento (su servidor, su ruta),
    /// él descarta frames sin rebajar la calidad de los demás.
    pub(super) fn step(&mut self, samples: &[QueueSample], current: u32, now: Instant) -> Option<u32> {
        let interval = self.last_sample.replace(now).map(|t| now.saturating_duration_since(t));
        let since_change = self.last_change.map_or(Duration::MAX, |t| now.saturating_duration_since(t));
        let mut next: Option<u32> = None;
        let mut calm = false;
        self.previous.retain(|id, _| samples.iter().any(|s| s.id == *id));
        for &sample in samples {
            let previous = self.previous.insert(sample.id, sample);
            let full = previous.map_or(sample.overflows > 0, |p| sample.overflows > p.overflows);
            calm |= !full && sample.fill <= 0.05;
            let draining = previous.is_some_and(|p| sample.fill + 0.02 < p.fill);
            let sustained = sample.fill >= 0.16 && previous.is_some_and(|p| p.fill >= 0.10);
            let throughput = previous.zip(interval).filter(|(_, dt)| !dt.is_zero()).map(|(p, dt)| {
                let bytes = sample.video_bytes.saturating_sub(p.video_bytes);
                (bytes as f64 * 8.0 * 0.90 / (1000.0 * dt.as_secs_f64())) as u32
            });
            let surge = previous.is_some_and(|p| sample.fill - p.fill > 0.10)
                && throughput.is_some_and(|kbps| kbps < current / 3);
            let urgent = full || surge || sample.fill >= 0.55;
            let proposal = 'proposal: {
                if !full && (draining || !(sustained || urgent)) {
                    break 'proposal current;
                }
                let cooldown = if urgent { Duration::from_millis(500) } else { Duration::from_secs(1) };
                if since_change < cooldown {
                    break 'proposal current;
                }
                // Sólo una cola con trabajo pendiente permite estimar la capacidad de subida.
                let measured = throughput.filter(|_| surge || previous.is_some_and(|p| p.fill >= 0.10));
                // Tras una bajada pueden quedar fotogramas grandes en la cola. Si ya sale
                // vídeo al ritmo necesario, deja que se vacíe antes de recortar más calidad.
                if !full && measured.is_some_and(|kbps| kbps >= current * 95 / 100) {
                    break 'proposal current;
                }
                let ceiling = current * 3 / 4;
                let (bitrate, floor) = match measured {
                    Some(0) => (current / 2, self.target / 4),
                    Some(kbps) => (kbps, self.minimum),
                    None => (ceiling, self.target / 4),
                };
                bitrate.min(if full { ceiling } else { current }).max(floor).max(self.minimum).min(current)
            };
            next = Some(next.map_or(proposal, |n| n.max(proposal)));
        }
        let mut next = next.unwrap_or(current);
        if !calm {
            self.calm_since = None;
        } else {
            let since = *self.calm_since.get_or_insert(now);
            if current < self.target && now.saturating_duration_since(since) >= Duration::from_secs(10)
                && since_change >= Duration::from_secs(5) {
                next = (current + (self.target / 10).max(100)).min(self.target);
            }
        }
        if next == current {
            return None;
        }
        self.last_change = Some(now);
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::{ADAPT_INTERVAL, Governor, QueueSample};
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    fn sample(fill: f32, overflows: u64, video_bytes: u64) -> QueueSample {
        QueueSample { id: 1, fill, overflows, video_bytes }
    }

    #[test]
    fn lowers_on_sustained_backlog_and_recovers_slowly() {
        let start = Instant::now();
        let mut g = Governor::new(6000, 1);
        let mut step = |tick, fill, overflows, bytes, current| {
            g.step(&[sample(fill, overflows, bytes)], current, start + ADAPT_INTERVAL * tick)
        };
        assert_eq!(step(0, 0.0, 0, 0, 6000), None);
        assert_eq!(step(1, 0.3, 0, 100_000, 6000), None, "tolera una ráfaga");
        assert_eq!(step(2, 0.4, 0, 225_000, 6000), Some(3600), "90 % de los 4000 kbps enviados");
        assert_eq!(step(3, 0.6, 1, 225_000, 3600), None, "no baja dos veces seguidas");
        assert_eq!(step(4, 0.8, 2, 225_000, 3600), Some(1800));
        assert_eq!(step(8, 0.4, 2, 500_000, 1800), None, "ya está vaciándose");
        let mut current = 1800;
        let mut raises = Vec::new();
        for tick in 9..200 {
            if let Some(next) = step(tick, 0.0, 2, 500_000, current) {
                raises.push((tick, next));
                current = next;
            }
        }
        assert_eq!(raises[0], (49, 2400));
        assert_eq!(raises[1], (69, 3000));
        assert_eq!(current, 6000);
    }

    #[test]
    fn one_slow_destination_does_not_lower_the_others() {
        let start = Instant::now();
        let mut g = Governor::new(10_000, 1);
        let at = |tick| start + ADAPT_INTERVAL * tick;
        let slow = |fill, overflows| QueueSample { id: 1, fill, overflows, video_bytes: 0 };
        let healthy = |bytes| QueueSample { id: 2, fill: 0.0, overflows: 0, video_bytes: bytes };
        let mut current = 10_000;
        for tick in 0..120u32 {
            let fill = (0.2 + tick as f32 * 0.05).min(1.0);
            if let Some(next) = g.step(&[slow(fill, u64::from(tick / 4)), healthy(u64::from(tick) * 300_000)], current, at(tick)) {
                current = next;
            }
        }
        assert_eq!(current, 10_000, "un servidor lento no debe rebajar al resto");
        // Si todos se saturan (la subida no da abasto), sí baja.
        let both = |tick: u32| [slow(0.6, u64::from(tick)), QueueSample { id: 2, fill: 0.6, overflows: u64::from(tick), video_bytes: 0 }];
        let lowered = (120..130).find_map(|tick| g.step(&both(tick), current, at(tick)));
        assert!(lowered.is_some_and(|kbps| kbps < 10_000));
    }

    #[test]
    fn ignores_offline_destinations_and_respects_floor() {
        let start = Instant::now();
        let mut g = Governor::new(2000, 1);
        let mut current = 2000;
        for i in 0..16 {
            current = g.step(&[sample(0.9, i, 0)], current, start + ADAPT_INTERVAL * i as u32).unwrap_or(current);
        }
        assert_eq!(current, 500);
        for i in 16..100 {
            assert_eq!(g.step(&[], current, start + ADAPT_INTERVAL * i), None);
        }
    }

    #[test]
    fn handles_an_uplink_drop_with_three_tracks() {
        for (fps, uplink_kbps) in [(30, 4000), (60, 2000), (60, 4000), (60, 8000), (60, 16000)] {
            simulate_uplink(fps, uplink_kbps);
        }
    }

    // Cola FIFO con tres calidades y AAC. Limita la lectura durante 5 s y
    // cuenta los bytes de vídeo al terminar cada paquete, como el emisor RTMP.
    fn simulate_uplink(track_fps: u32, uplink_kbps: u32) {
        let start = Instant::now();
        let mut governor = Governor::new(12000, 3);
        let mut current = 12000;
        let mut queue = VecDeque::<(u64, u64)>::new();
        let mut sent_video = 0u64;
        let mut lost = 0;
        let mut peak = 0;
        let mut lowest = current;
        let mut recovered_peak = 0;
        // Tres pistas de vídeo: la cola de la conexión multipista es tres veces la de una.
        const CAPACITY: usize = super::super::output::QUEUE_CAPACITY * 3;
        for ms in 0..9000u32 {
            for (fps, share) in [(track_fps, 65), (track_fps, 25), (track_fps, 10), (47, 0)] {
                if (ms + 1) * fps / 1000 == ms * fps / 1000 { continue; }
                let bytes = if share == 0 { 160000 / 8 / fps } else { current * 1000 * share / 100 / 8 / fps };
                if queue.len() == CAPACITY { lost += 1; } else { queue.push_back((bytes as u64, if share == 0 { 0 } else { bytes as u64 })); }
            }
            let mut budget = if (1000..6000).contains(&ms) { u64::from(uplink_kbps) / 8 } else { 2000 };
            while let Some((bytes, video)) = queue.front_mut() {
                let n = budget.min(*bytes);
                budget -= n;
                *bytes -= n;
                if *bytes == 0 {
                    sent_video += *video;
                    queue.pop_front();
                }
                if budget == 0 { break; }
            }
            peak = peak.max(queue.len());
            if ms >= 8000 { recovered_peak = recovered_peak.max(queue.len()); }
            if ms % 250 == 0 {
                let input = sample(queue.len() as f32 / CAPACITY as f32, lost, sent_video);
                if let Some(next) = governor.step(&[input], current, start + Duration::from_millis(ms as u64)) {
                    current = next;
                    lowest = lowest.min(current);
                }
            }
        }
        println!("{track_fps} fps, subida {uplink_kbps} kbps: cola {peak}/{CAPACITY}, descartes {lost}, bitrate mínimo {lowest}");
        assert_eq!(lost, 0);
        if uplink_kbps < 12000 {
            assert!(lowest < uplink_kbps);
        } else {
            assert_eq!(lowest, 12000, "un enlace sano conserva la calidad configurada");
        }
        assert!(recovered_peak <= 4, "tras recuperarse el enlace sólo queda la ráfaga de un frame");
    }
}

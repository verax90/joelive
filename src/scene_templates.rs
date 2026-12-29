//! Escenas ya montadas con las fuentes de siempre: se crean desde el «+» de
//! Escenas y a partir de ahí se editan como cualquier otra.

use crate::config::{Canvas, Config, Countdown, LowerThird, Scene, Source, SourceKind, Visualizer};
use crate::engine::{compositor, text};
use crate::i18n::tr;

const BACKDROP: u32 = 0x120F1C;
const WHITE: u32 = 0xFFFFFF;
const SOFT: u32 = 0xB7A8FF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneTemplate {
    /// Antes de empezar: cuenta atrás y música.
    Starting,
    /// Un descanso: el chat sigue a la vista.
    Break,
    /// La despedida.
    Ending,
    /// Para tocar o pinchar: lo que suena, el chat y las alertas, y sitio para la cámara.
    Music,
}

impl SceneTemplate {
    pub const ALL: [SceneTemplate; 4] = [SceneTemplate::Starting, SceneTemplate::Break, SceneTemplate::Ending, SceneTemplate::Music];

    pub fn label(self) -> &'static str {
        match self {
            SceneTemplate::Starting => tr("Empezamos", "Starting soon"),
            SceneTemplate::Break => tr("Ahora vuelvo", "Be right back"),
            SceneTemplate::Ending => tr("Se acabó", "Stream ended"),
            SceneTemplate::Music => tr("Sesión musical", "Music session"),
        }
    }

    /// La escena para los lienzos de `config`.
    pub fn build(self, config: &Config) -> Scene {
        let mut scene = Scene::new(self.label());
        scene.sources = self.sources(config, Canvas::Main);
        if config.vertical.enabled {
            // Las mismas fuentes, colocadas para el lienzo vertical.
            for (source, vertical) in scene.sources.iter_mut().zip(self.sources(config, Canvas::Vertical)) {
                source.vertical = Some(vertical.layout(Canvas::Main));
            }
        }
        scene
    }

    fn sources(self, config: &Config, canvas: Canvas) -> Vec<Source> {
        let size = config.canvas_size(canvas);
        let (cw, ch) = (size.0 as f32, size.1 as f32);
        // El tamaño de letra es de la fuente, no del lienzo: lo manda el principal.
        let main = config.canvas_size(Canvas::Main);
        let k = (main.0 as f32 / 1920.0).min(main.1 as f32 / 1080.0);
        // Texto centrado en (`x`, `y`), en fracciones del lienzo, y a lo sumo `max` de ancho.
        let put = |source: &mut Source, (w, h): (f32, f32), x: f32, y: f32, max: f32| {
            let fit = (cw * max / w).min(1.0);
            let (w, h) = ((w * fit).round(), (h * fit).round());
            (source.x, source.y, source.w, source.h) = ((cw * x - w / 2.0).round(), (ch * y - h / 2.0).round(), w, h);
        };
        let label = |name: &str, words: &str, letter: f32, rgb: u32, x: f32, y: f32, max: f32| {
            let letter = (letter * k).round();
            let (w, h) = text::measure(words, &text::TextStyle::bold(letter, rgb));
            let mut source = Source::new(name, SourceKind::Text { text: words.into(), size: letter, rgb }, size);
            put(&mut source, (w.max(1) as f32, h.max(1) as f32), x, y, max);
            source
        };
        let title = tr("Título", "Title");
        let subtitle = tr("Subtítulo", "Subtitle");
        let mut backdrop = Source::new(tr("Fondo", "Backdrop"), SourceKind::Color { rgb: BACKDROP }, size);
        // Para no arrastrarlo sin querer al mover lo de encima.
        backdrop.locked = true;
        let music = Source::new(tr("Visualizador", "Visualizer"), SourceKind::Visualizer(Visualizer::default()), size);
        let mut sources = vec![backdrop, music];
        match self {
            SceneTemplate::Starting => {
                sources.push(label(title, tr("Empezamos enseguida", "Starting soon"), 120.0, WHITE, 0.5, 0.3, 0.9));
                let mut countdown = Countdown::default();
                countdown.style.size = (150.0 * k).round();
                countdown.style.rgb = SOFT;
                countdown.style.background = false;
                countdown.style.end_text = tr("¡Ya!", "Now!").into();
                let measured = compositor::countdown_size(&countdown);
                let mut timer = Source::new(tr("Cuenta atrás", "Countdown"), SourceKind::Countdown(countdown), size);
                let fallback = (timer.w, timer.h);
                put(&mut timer, measured.unwrap_or(fallback), 0.5, 0.5, 0.9);
                sources.push(timer);
            }
            SceneTemplate::Break => {
                // El chat ocupa la columna derecha; en vertical, la parte de arriba es del título.
                let (x, y, max) = if ch > cw { (0.5, 0.12, 0.9) } else { (0.35, 0.36, 0.6) };
                sources.push(label(title, tr("Ahora vuelvo", "Be right back"), 130.0, WHITE, x, y, max));
                sources.push(label(subtitle, tr("Dame un par de minutos", "Give me a couple of minutes"), 54.0, SOFT, x, y + 0.13, max));
                sources.push(Source::new("Chat", SourceKind::ChatFeed(Default::default()), size));
            }
            SceneTemplate::Ending => {
                sources.push(label(title, tr("¡Gracias por venir!", "Thanks for watching!"), 130.0, WHITE, 0.5, 0.32, 0.9));
                sources.push(label(subtitle, tr("Nos vemos en el próximo directo", "See you next stream"), 58.0, SOFT, 0.5, 0.46, 0.9));
                if let Some(account) = &config.twitch {
                    let link = format!("twitch.tv/{}", account.login);
                    sources.push(label(tr("Redes", "Links"), &link, 46.0, WHITE, 0.5, 0.58, 0.9));
                }
            }
            SceneTemplate::Music => {
                // Cajas en fracciones del lienzo: en horizontal el chat va a la derecha y
                // el hueco del centro queda para la cámara; en vertical, todo apilado.
                let tall = ch > cw;
                let boxed = |name: &str, kind: SourceKind, (x, y, w, h): (f32, f32, f32, f32)| {
                    let mut source = Source::new(name, kind, size);
                    (source.x, source.y, source.w, source.h) = ((cw * x).round(), (ch * y).round(), (cw * w).round(), (ch * h).round());
                    source
                };
                let (x, y, max) = if tall { (0.5, 0.07, 0.9) } else { (0.33, 0.1, 0.56) };
                sources.push(label(title, tr("Sesión musical", "Music session"), 84.0, WHITE, x, y, max));
                let alerts = if tall { (0.1, 0.14, 0.8, 0.22) } else { (0.08, 0.2, 0.5, 0.42) };
                sources.push(boxed(tr("Alertas", "Alerts"), SourceKind::TwitchAlerts(Default::default()), alerts));
                let chat = if tall { (0.06, 0.4, 0.88, 0.36) } else { (0.68, 0.06, 0.29, 0.8) };
                sources.push(boxed("Chat", SourceKind::ChatFeed(Default::default()), chat));
                let mut song = LowerThird::now_playing();
                song.size = (song.size * k).round().max(16.0);
                let playing = if tall { (0.06, 0.8, 0.88, 0.1) } else { (0.04, 0.7, 0.6, 0.18) };
                sources.push(boxed(tr("Ahora suena", "Now playing"), SourceKind::NowPlaying(song), playing));
            }
        }
        sources
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_fit_every_canvas() {
        for (width, height) in [(1920, 1080), (1280, 720), (1080, 1920)] {
            let mut config = Config::default();
            (config.video.width, config.video.height) = (width, height);
            config.vertical.enabled = true;
            for template in SceneTemplate::ALL {
                let scene = template.build(&config);
                for canvas in [Canvas::Main, Canvas::Vertical] {
                    let (cw, ch) = config.canvas_size(canvas);
                    let boxes: Vec<_> = scene.sources.iter().map(|s| (s.name.clone(), s.layout(canvas))).collect();
                    for (name, l) in &boxes {
                        assert!(
                            l.x >= 0.0 && l.y >= 0.0 && l.x + l.w <= cw as f32 && l.y + l.h <= ch as f32,
                            "{template:?} {canvas:?} {cw}×{ch}: «{name}» se sale: {l:?}"
                        );
                    }
                    // Fondo y visualizador van debajo de todo; lo demás no se pisa.
                    for (i, (a, p)) in boxes.iter().enumerate().skip(2) {
                        for (b, q) in &boxes[i + 1..] {
                            let apart = p.x + p.w <= q.x || q.x + q.w <= p.x || p.y + p.h <= q.y || q.y + q.h <= p.y;
                            assert!(apart, "{template:?} {canvas:?} {cw}×{ch}: «{a}» pisa «{b}»");
                        }
                    }
                }
            }
        }
    }
}

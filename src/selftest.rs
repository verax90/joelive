//! Prueba de extremo a extremo sin UI: compone, codifica, graba y emite.
//! Uso: midulive --selftest [rtmp://127.0.0.1:1935/live clave] [--hevc] [--secs N] [--video RUTA]
//! (con --vertical y --late-vertical, el destino vertical entra y sale en pleno directo)
//! [--resync] resincroniza dos veces durante la emisión de prueba.
//! [--chat MS] añade la fuente «Chat» con un mensaje cada MS milisegundos (0 = sin mensajes).
//! [--browser URL] [--browser-full] [--effects] [--remove-bg] [--vertical] [--record-vertical] [--record-same] [--pause-record] [--transition] [--snapshot RUTA.png]
//! [--measure-metal] tiempo GPU acumulado en ns y número de previews escalados.
//! [--image RUTA] añade un logo, [--cover] tapa el vídeo, [--reveal] quita la cartela a mitad, [--browser-adaptive] espacia capturas.
//! [--show-notifications] captura la pantalla sin ocultar los avisos de macOS.

use crate::config::{Config, Destination, EncoderKind, Platform, Scene, Source, SourceKind};
use crate::engine::Engine;
use crate::{arg_value, flag};
use std::time::Duration;

pub fn run(args: &[String]) -> i32 {
    #[cfg(target_os = "macos")]
    use crate::engine::compositor::{MEASURE_METAL, METAL_NS, SCALED_PREVIEWS};
    #[cfg(target_os = "macos")]
    use std::sync::atomic::Ordering::Relaxed;
    #[cfg(target_os = "macos")]
    let measure = flag(args, "--measure-metal");
    #[cfg(target_os = "macos")]
    MEASURE_METAL.store(measure, Relaxed);
    let mut config = Config::default();
    let (width, height, fps, kbps) = if flag(args, "--1080p60") {
        (1920, 1080, 60, 6000)
    } else if flag(args, "--1080p30") {
        (1920, 1080, 30, 10_000)
    } else {
        (1280, 720, 30, 2500)
    };
    config.video.width = width;
    config.video.height = height;
    config.video.fps = fps;
    config.output.video_bitrate_kbps = kbps;
    config.output.record_dir = std::env::temp_dir().join("midulive-selftest").to_string_lossy().to_string();
    config.audio.mic_enabled = false;
    config.audio.system_enabled = false;
    // Para comparar el coste de ocultar los avisos de macOS en la captura.
    config.hide_notifications = !flag(args, "--show-notifications");
    if flag(args, "--hevc") {
        config.output.encoder = EncoderKind::HevcHardware;
    }
    if flag(args, "--software") {
        config.output.encoder = EncoderKind::H264Software;
    }
    let secs: u64 = arg_value(args, "--secs").and_then(|s| s.parse().ok()).unwrap_or(4);
    let rtmp: Vec<&String> = args.iter().filter(|a| a.starts_with("rtmp")).collect();

    let canvas = (config.video.width, config.video.height);
    let mut scene = Scene::new("Selftest");
    scene.sources.push(Source::new("Fondo", SourceKind::Color { rgb: 0x1E3A8A }, canvas));
    let mut bar = Source::new("Barra", SourceKind::Color { rgb: 0xFF0000 }, canvas);
    (bar.x, bar.y, bar.w, bar.h) = (0.0, 0.0, 200.0, 200.0);
    scene.sources.push(bar);
    let text = SourceKind::Text { text: "Joelive selftest".into(), size: 96.0, rgb: 0xFFFFFF };
    scene.sources.push(Source::new("Texto", text, canvas));
    if flag(args, "--demo-config") {
        // Genera un perfil de demostración en MIDULIVE_CONFIG_DIR (para capturas y pruebas de UI).
        let mut demo = Config::default();
        let canvas = (demo.video.width, demo.video.height);
        let scene = &mut demo.scenes[0];
        scene.name = "Directo".into();
        scene.sources.push(Source::new("Fondo", SourceKind::Color { rgb: 0x141B3A }, canvas));
        let mut title = Source::new(
            "Título",
            SourceKind::Text { text: "Joelive en directo".into(), size: 120.0, rgb: 0xFFFFFF },
            canvas,
        );
        (title.x, title.y, title.w, title.h) = (120.0, 120.0, 1200.0, 160.0);
        scene.sources.push(title);
        let mut bar = Source::new("Barra", SourceKind::Color { rgb: 0x7C6CFF }, canvas);
        (bar.x, bar.y, bar.w, bar.h) = (120.0, 300.0, 420.0, 14.0);
        scene.sources.push(bar);
        let camera = arg_value(args, "--camera-id").unwrap_or_default();
        scene.sources.push(Source::new("Cámara", SourceKind::Camera { device_id: camera }, canvas));
        let mut second = Scene::new("Pausa");
        second.sources.push(Source::new("Fondo", SourceKind::Color { rgb: 0x0F172A }, canvas));
        demo.scenes.push(second);
        for (i, url) in rtmp.iter().enumerate() {
            if let Some(dest) = demo.destinations.get_mut(i) {
                dest.server = (*url).clone();
                dest.key = "selftest".into();
                dest.enabled = true;
            }
        }
        demo.output.record_dir = config.output.record_dir.clone();
        return match demo.save() {
            Ok(()) => {
                println!("perfil escrito en {}", Config::path().display());
                0
            }
            Err(e) => {
                eprintln!("FALLO: {e}");
                1
            }
        };
    }
    if flag(args, "--probe") {
        return probe_platforms();
    }
    if flag(args, "--list") {
        use crate::engine::devices;
        println!("permiso de pantalla: {}", devices::screen_permission());
        println!("contenido: {:#?}", devices::list_shareable());
        let cameras = devices::list_cameras();
        println!("cámaras: {cameras:?}");
        for camera in &cameras {
            println!("formatos de {}: {:#?}", camera.name, devices::camera_modes(&camera.id));
        }
        println!("micrófonos: {:?}", devices::list_microphones());
        return 0;
    }
    if flag(args, "--display") {
        // La pantalla pedida o la primera que ofrezca ScreenCaptureKit (puede no
        // estar la principal: dormida o apagada).
        use crate::engine::devices;
        let display_id = arg_value(args, "--display-id").and_then(|id| id.parse().ok())
            .or_else(|| devices::list_shareable().displays.first().map(|d| d.id))
            .unwrap_or_else(devices::main_display_id);
        let display = SourceKind::Display { display_id, show_cursor: true, uuid: None };
        let mut src = Source::new("Pantalla", display, canvas);
        (src.x, src.y, src.w, src.h) = (320.0, 180.0, 640.0, 360.0);
        scene.sources.push(src);
        config.audio.system_enabled = true;
    }
    if let Some(id) = arg_value(args, "--window") {
        let window = SourceKind::Window { window_id: id.parse().unwrap_or(0), title: String::new() };
        let mut src = Source::new("Ventana", window, canvas);
        (src.x, src.y, src.w, src.h) = (320.0, 240.0, 900.0, 440.0);
        scene.sources.push(src);
    }
    if flag(args, "--camera") {
        let device_id = arg_value(args, "--camera-id").unwrap_or_default();
        scene.sources.push(Source::new("Cámara", SourceKind::Camera { device_id }, canvas));
    }
    if let Some(path) = arg_value(args, "--video") {
        // Vídeo en bucle en el cuadrante inferior derecho; su audio sustituye al tono de prueba.
        let mut src = Source::new("Vídeo", SourceKind::Video { path, looping: true, muted: false }, canvas);
        (src.x, src.y, src.w, src.h) = (640.0, 360.0, 640.0, 360.0);
        scene.sources.push(src);
    }
    if let Some(path) = arg_value(args, "--image") {
        let mut src = Source::new("Logo", SourceKind::Image { path }, canvas);
        src.set_rect((30., 30., 320., 320.));
        scene.sources.push(src);
    }
    let reveal = flag(args, "--reveal");
    let mut cover_id = None;
    if reveal || flag(args, "--cover") {
        let cover = Source::new("Cartela", SourceKind::Color { rgb: 0x166534 }, canvas);
        cover_id = Some(cover.id);
        scene.sources.push(cover);
    }
    #[cfg(target_os = "linux")]
    if flag(args, "--with-replay") {
        let kind = SourceKind::Replay(crate::config::ReplaySource { secs: 5, speed: 50, save: true });
        let mut source = Source::new("Repetición", kind, canvas);
        source.set_rect((canvas.0 as f32 * 0.5, 0.0, canvas.0 as f32 * 0.5, canvas.1 as f32 * 0.5));
        scene.sources.push(source);
    }
    if flag(args, "--countdown") {
        // Cuenta atrás de 3 s que arranca ya: permite ver el cambio de texto cada segundo.
        let mut countdown = crate::config::Countdown { duration_secs: 3, ..Default::default() };
        countdown.style.prefix = "Empezamos en".into();
        countdown.style.end_text = "¡Empezamos!".into();
        countdown.start(crate::config::now_ms());
        let mut src = Source::new("Cuenta atrás", SourceKind::Countdown(countdown.clone()), canvas);
        if let Some((w, h)) = crate::engine::compositor::countdown_size(&countdown) {
            let (cw, ch) = (canvas.0 as f32, canvas.1 as f32);
            src.set_rect((((cw - w) / 2.).round(), ((ch - h) / 2.).round(), w, h));
        }
        scene.sources.push(src);
    }
    if let Some(url) = arg_value(args, "--browser") {
        let mut browser = crate::config::BrowserSource { url, width: 1280, height: 720, ..Default::default() };
        if let Some(volume) = arg_value(args, "--browser-volume").and_then(|v| v.parse().ok()) {
            browser.volume = volume;
        }
        browser.muted = flag(args, "--browser-mute");
        if flag(args, "--browser-full") {
            (browser.width, browser.height) = (width, height);
        }
        if let Some(fps) = arg_value(args, "--browser-fps").and_then(|v| v.parse().ok()) {
            browser.fps = fps;
        }
        browser.adaptive_fps = flag(args, "--browser-adaptive");
        scene.sources.push(Source::new("Navegador", SourceKind::Browser(browser), canvas));
    }
    let chat_ms: Option<u64> = arg_value(args, "--chat").and_then(|v| v.parse().ok());
    if chat_ms.is_some() {
        scene.sources.push(Source::new("Chat", SourceKind::ChatFeed(Default::default()), canvas));
    }
    // Efectos sobre la cámara o el vídeo: círculo con borde y sombra, y quitar el fondo.
    for source in scene.sources.iter_mut().filter(|s| s.kind.supports_background_removal()) {
        if flag(args, "--effects") {
            source.effects.mask = crate::config::Mask::Circle;
            source.effects.border_width = 8.0;
            source.effects.border_rgb = 0x7C6CFF;
            source.effects.shadow = true;
        }
        source.effects.remove_background = flag(args, "--remove-bg");
    }
    if flag(args, "--mic") {
        config.audio.mic_enabled = true;
        config.audio.mic_device = arg_value(args, "--mic-id");
    }
    if flag(args, "--system-audio") {
        config.audio.system_enabled = true;
    }
    // `--music-template`: la escena es la plantilla «Sesión musical».
    if flag(args, "--music-template") {
        let mut config = crate::config::Config::default();
        (config.video.width, config.video.height) = (width, height);
        scene.sources = crate::scene_templates::SceneTemplate::Music.build(&config).sources;
    }
    // `--now-playing`: una fuente «Ahora suena» (lee el reproductor que haya en el bus).
    if flag(args, "--now-playing") {
        let kind = SourceKind::NowPlaying(crate::config::LowerThird::now_playing());
        let mut source = Source::new("Ahora suena", kind, canvas);
        (source.x, source.y, source.w, source.h) = (40.0, height as f32 * 0.6, width as f32 * 0.7, height as f32 * 0.3);
        scene.sources.push(source);
    }
    // `--weather LUGAR`: una fuente «El tiempo» de ese lugar (pregunta a Open-Meteo).
    if let Some(place) = arg_value(args, "--weather") {
        let kind = SourceKind::Weather(crate::config::LowerThird { title: place, ..crate::config::LowerThird::weather() });
        let mut source = Source::new("El tiempo", kind, canvas);
        (source.x, source.y, source.w, source.h) = (40.0, height as f32 * 0.1, width as f32 * 0.7, height as f32 * 0.3);
        scene.sources.push(source);
    }
    // `--last-follower NOMBRE`: una fuente «Último seguidor» con ese nombre.
    let last_follower = arg_value(args, "--last-follower");
    if last_follower.is_some() {
        let mut source = Source::new("Último seguidor", SourceKind::LastFollower(crate::config::LowerThird::now_playing()), canvas);
        (source.x, source.y, source.w, source.h) = (40.0, height as f32 * 0.35, width as f32 * 0.7, height as f32 * 0.3);
        scene.sources.push(source);
    }
    // `--alert-media ARCHIVO`: una fuente de alertas con esa imagen o vídeo, y una alerta al segundo.
    let alert_media = arg_value(args, "--alert-media");
    if let Some(path) = &alert_media {
        let style = crate::config::TwitchAlertStyle { media_path: path.clone(), ..Default::default() };
        let mut source = Source::new("Alertas", SourceKind::TwitchAlerts(style), canvas);
        (source.x, source.y, source.w, source.h) = (width as f32 * 0.25, height as f32 * 0.1, width as f32 * 0.5, height as f32 * 0.8);
        scene.sources.push(source);
    }
    if flag(args, "--record-same") {
        config.output.record_quality = crate::config::RecordQuality::SameAsStream;
    }
    if flag(args, "--vertical") {
        config.vertical.enabled = true;
        config.vertical.width = height;
        config.vertical.height = width;
        config.vertical.bitrate_kbps = kbps;
        config.vertical.record = flag(args, "--record-vertical");
    }
    config.active_scene = scene.id;
    config.scenes = vec![scene];
    config.ensure_vertical_layouts();

    config.destinations.clear();
    for (i, url) in rtmp.iter().enumerate() {
        let mut dest = Destination::new(Platform::Custom);
        dest.name = format!("Destino {}", i + 1);
        dest.server = (*url).clone();
        dest.key = "selftest".into();
        dest.enabled = true;
        // Con --vertical, el último destino recibe el lienzo vertical.
        if config.vertical.enabled && i + 1 == rtmp.len() {
            dest.canvas = crate::config::Canvas::Vertical;
        }
        config.destinations.push(dest);
    }
    let snapshot = arg_value(args, "--snapshot");
    let preview_canvas =
        if config.vertical.enabled && flag(args, "--preview-vertical") { crate::config::Canvas::Vertical } else { crate::config::Canvas::Main };

    let (engine, _preview_rx) = Engine::new(&config);
    if let Some(follower) = last_follower {
        engine.set_last_events(&crate::config::LastEvents { follower, subscriber: String::new() });
    }
    engine.set_transition(config.transition);
    engine.set_preview_canvases(&[preview_canvas]);
    let size = config.canvas_size(preview_canvas);
    engine.set_preview_size(preview_canvas, size.0, size.1);
    if let Some(ms) = chat_ms.filter(|ms| *ms > 0) {
        let engine = engine.clone();
        std::thread::spawn(move || {
            let mut messages = std::collections::VecDeque::new();
            for key in 1..u64::MAX {
                let platform = if key % 2 == 0 { Platform::Twitch } else { Platform::YouTube };
                let text = format!("Mensaje número {key} {}", "del chat de prueba ".repeat(key as usize % 5));
                let content = crate::config::ChatHighlight { key, name: "espectador".into(), color: 0xFF8FB1, text, ..Default::default() };
                messages.push_back(crate::config::ChatMessage { platform, content: content.into() });
                if messages.len() > 100 {
                    messages.pop_front();
                }
                engine.set_chat_messages(messages.iter().cloned().collect());
                std::thread::sleep(Duration::from_millis(ms));
            }
        });
    }
    // Señal de audio de prueba: tono de 440 Hz.
    let mic = engine.mixer().mic.clone();
    let tone = !config.audio.mic_enabled && arg_value(args, "--video").is_none() && !flag(args, "--no-tone");
    std::thread::spawn(move || {
        if !tone {
            return;
        }
        // Las muestras siguen al reloj, no al `sleep` (que en Linux siempre se pasa
        // un poco: con 480 muestras por vuelta faltaría señal y habría huecos).
        let start = std::time::Instant::now();
        let mut n = 0u64;
        loop {
            let due = start.elapsed().as_nanos() as u64 * 48_000 / 1_000_000_000;
            if due > n {
                let block: Vec<f32> = (n..due)
                    .map(|i| ((i as f32 / 48000.0) * 440.0 * std::f32::consts::TAU).sin() * 0.3)
                    .collect();
                n = due;
                mic.push_interleaved(&block, 1, None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });

    // Con el preview ya a la vista, como en la app.
    engine.preview_seen();
    std::thread::sleep(Duration::from_millis(300));
    if chat_ms.is_some() && let Some(path) = arg_value(args, "--snapshot") {
        save_png(engine.preview_frame(preview_canvas), &path.replace(".png", "-antes.png"));
    }
    let path = match engine.start_record(&config) {
        Ok(path) => path,
        // Joelive: en Linux la grabación llega más adelante; se prueba sólo la emisión.
        Err(e) if cfg!(not(target_os = "macos")) => {
            eprintln!("AVISO start_record: {e:#} (se sigue sin grabar)");
            std::path::PathBuf::new()
        }
        Err(e) => {
            eprintln!("FALLO start_record: {e:#}");
            return 1;
        }
    };
    // --late-vertical: el destino vertical se suma a un tercio de la prueba y se
    // quita a dos tercios, con la emisión en marcha (como el interruptor de la app).
    let late = flag(args, "--late-vertical") && config.vertical.enabled && config.destinations.len() > 1;
    let late_dest = late.then(|| config.destinations.last().cloned()).flatten();
    if let Some(dest) = &late_dest {
        config.destinations.last_mut().unwrap().enabled = false;
        println!("destino tardío: {}", dest.name);
    }
    if !config.destinations.is_empty() {
        if let Err(e) = engine.start_stream(&config) {
            eprintln!("FALLO start_stream: {e:#}");
            return 1;
        }
    }
    let resync = flag(args, "--resync");
    #[cfg(target_os = "linux")]
    let replay = flag(args, "--with-replay");
    let transition = flag(args, "--transition");
    #[cfg(target_os = "macos")]
    let start = std::time::Instant::now();
    for i in 0..secs {
        for _ in 0..10 {
            // Mantiene vivo el preview (en la app lo marca la ventana al pintarse).
            engine.preview_seen();
            std::thread::sleep(Duration::from_millis(100));
        }
        // Como la interfaz cada segundo: reabre cámaras y micro caídos o colgados.
        engine.check_audio_devices();
        // --pause-record: la grabación para en el segundo tercio y sigue en el mismo archivo.
        #[cfg(target_os = "linux")]
        if flag(args, "--pause-record") && (i + 1 == secs / 3 || i + 1 == secs * 2 / 3) {
            engine.set_record_paused(i + 1 == secs / 3);
            println!("t={}s grabación en pausa: {}", i + 1, engine.is_record_paused());
        }
        if resync && (i + 1 == secs / 3 || i + 1 == secs * 2 / 3) {
            if !engine.resync_stream() {
                eprintln!("FALLO: ningún destino conectado para resincronizar");
                return 1;
            }
            println!("t={}s resincronización solicitada", i + 1);
        }
        // --with-replay: a mitad de prueba, los últimos 5 s a media velocidad.
        #[cfg(target_os = "linux")]
        if replay && i == secs / 2 {
            match engine.play_replay(&config).map(|rx| rx.recv_blocking()) {
                Ok(Ok(Ok(saved))) => println!("t={}s repetición en marcha: {saved:?}", i + 1),
                other => {
                    eprintln!("FALLO repetición: {:?}", other.map(|r| r.map(|r| r.map_err(|e| format!("{e:#}")))));
                    return 1;
                }
            }
        }
        // A mitad de prueba se cambia la escena para verificar la recomposición en vivo.
        if i == secs / 2 {
            let mut scene = config.scenes[0].clone();
            scene.sources[0].kind = SourceKind::Color { rgb: 0x166534 };
            if reveal {
                scene.sources.retain(|source| Some(source.id) != cover_id);
            }
            if transition {
                // Otra escena: el cambio pasa por la transición (fundido de 300 ms).
                scene.id = crate::config::new_id();
                engine.set_scene(&scene);
                std::thread::sleep(Duration::from_millis(150));
                println!("en transición: {}", engine.in_transition());
                if let Some(path) = &snapshot {
                    let path = path.replace(".png", "-transicion.png");
                    save_png(engine.preview_frame(preview_canvas), &path);
                }
            } else {
                engine.set_scene(&scene);
            }
        }
        if let Some(dest) = &late_dest {
            if i == secs / 3 {
                match engine.add_destination(dest, &config) {
                    Ok(()) => println!("t={}s + {} (en directo)", i + 1, dest.name),
                    Err(e) => {
                        eprintln!("FALLO add_destination: {e:#}");
                        return 1;
                    }
                }
            }
            if i == secs * 2 / 3 {
                engine.remove_destination(dest.id);
                println!("t={}s − {} (en directo)", i + 1, dest.name);
            }
        }
        #[cfg(target_os = "macos")]
        if measure {
            println!("metal t={:.6} ns={} previews={}", start.elapsed().as_secs_f64(), METAL_NS.load(Relaxed), SCALED_PREVIEWS.load(Relaxed));
        }
        if i == 1 && alert_media.is_some() {
            engine.set_twitch_alert(Some(crate::config::TwitchAlert {
                key: 1,
                event: crate::config::TwitchAlertEvent::Follow,
                name: "shaina".into(),
                color: 0xBF94FF,
                title: "Nuevo seguidor".into(),
                ..Default::default()
            }));
        }
        // `--builtin-sound N`: el sonido de serie N de la botonera, al segundo.
        if i == 1 && let Some(n) = arg_value(args, "--builtin-sound").and_then(|n| n.parse::<usize>().ok()) {
            let path = crate::engine::sounds::builtin_files().ok().and_then(|paths| paths.get(n).cloned());
            println!("sonido de serie {n}: {:?}", path.as_ref().map(|p| engine.play_sound(p, 0.8).map_err(|e| e.to_string())));
        }
        // `--say "UNA|OTRA"`: el lector de chat dice esas frases, una tras otra, desde el segundo 1.
        if i == 1 && let Some(text) = arg_value(args, "--say") {
            let speaker = engine.clone();
            let reader = crate::tts::Reader::new(Box::new(move |wav, volume| speaker.play_speech(&wav.to_string_lossy(), volume)));
            match reader {
                Ok(reader) => {
                    let settings = crate::config::ChatReader { enabled: true, ..Default::default() };
                    for phrase in text.split('|') {
                        reader.say(phrase.to_string(), &settings);
                    }
                    // Su hilo sigue hasta acabar la cola.
                    std::mem::forget(reader);
                }
                Err(e) => println!("lector de chat: {e:#}"),
            }
        }
        if i == 1 && flag(args, "--alert-sound") {
            if let Err(e) = engine.play_alert_sound("", 0.8, true) {
                println!("sonido de alerta: {e:#}");
            }
        }
        let s = engine.stats();
        let levels = engine.levels();
        println!(
            "t={}s audio: mic={:.3}{} sistema={:.3}{} mezcla={:.3}",
            i + 1,
            levels.mic.0.max(levels.mic.1),
            if levels.mic_live { "" } else { " (sin señal)" },
            levels.system.0.max(levels.system.1),
            if levels.system_live { "" } else { " (sin señal)" },
            levels.master.0.max(levels.master.1),
        );
        println!(
            "t={}s fps={:.1} codificados={} retrasados={} kbps={} cpu={:.1}% mem={:.0}MB grab={}KB destinos={:?}",
            i + 1,
            s.render_fps,
            s.frames_encoded,
            s.frames_lagged,
            s.total_kbps,
            s.cpu_percent,
            s.mem_mb,
            s.record_bytes / 1024,
            s.dests.iter().map(|d| (d.state.clone(), d.kbps, d.dropped_frames)).collect::<Vec<_>>()
        );
        if late_dest.is_some() {
            println!("t={}s lienzos={:?}", i + 1, s.bitrates.iter().map(|b| b.canvas).collect::<Vec<_>>());
        }
    }
    let preview = engine.preview_frame(preview_canvas).map(|p| (p.width(), p.height()));
    println!("preview={preview:?} bitrates={:?}", engine.stats().bitrates);
    let health = engine.frame_health(&config.scenes[0]);
    println!("estado de las fuentes: {health:?}");
    if let Some(path) = &snapshot {
        save_png(engine.preview_frame(preview_canvas), path);
    }
    engine.stop_stream();
    engine.stop_record();
    engine.wait_for_outputs();
    let s = engine.stats();
    if let Some(err) = s.record_error {
        eprintln!("FALLO grabación: {err}");
        return 1;
    }
    println!("ARCHIVO {}", path.display());
    0
}

/// Joelive: guardar el preview como PNG en Linux llegará con el compositor.
#[cfg(not(target_os = "macos"))]
fn save_png(frame: Option<crate::engine::sys::PixelBuffer>, path: &str) {
    let _ = frame;
    eprintln!("no se pudo guardar {path}: todavía no disponible en Linux");
}

/// Guarda un frame (NV12 o BGRA) como PNG.
#[cfg(target_os = "macos")]
fn save_png(frame: Option<crate::engine::sys::PixelBuffer>, path: &str) {
    let Some(frame) = frame else {
        eprintln!("sin frame para {path}");
        return;
    };
    match platform::ci::write_png(&frame, path) {
        Ok(()) => println!("PNG {path}"),
        Err(e) => eprintln!("no se pudo guardar {path}: {e}"),
    }
}

/// Sonda de conectividad: abre una sesión RTMP(S) real contra el servidor de ingesta
/// por defecto de cada plataforma con una clave inventada. No envía audio ni vídeo.
/// Sirve para comprobar DNS, TLS, handshake RTMP y el comando `connect`.
fn probe_platforms() -> i32 {
    use crate::engine::rtmp::RtmpClient;
    let mut failures = 0;
    for platform in Platform::ALL {
        let server = platform.default_server();
        if server.is_empty() {
            println!("{:<10} (sin servidor por defecto: lo indica la propia plataforma)", platform.label());
            continue;
        }
        let started = std::time::Instant::now();
        let outcome = match RtmpClient::connect(server, "midulive-probe-clave-invalida", false) {
            Ok(client) => {
                client.close();
                "OK    sesión RTMP completa; el servidor aceptó `publish` (valida la clave al recibir vídeo)".to_string()
            }
            Err(e) => {
                let text = format!("{e:#}");
                // Llegar hasta `publish` y que rechace la clave inventada es el resultado esperado.
                if text.contains("rechazó la publicación") {
                    format!("OK    handshake y `connect` correctos; clave inventada rechazada ({text})")
                } else {
                    failures += 1;
                    format!("FALLO {text}")
                }
            }
        };
        println!("{:<10} {server}\n           {outcome} [{} ms]", platform.label(), started.elapsed().as_millis());
    }
    (failures > 0) as i32
}

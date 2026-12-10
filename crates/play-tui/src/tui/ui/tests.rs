use std::time::{Duration, Instant};

use play_audio::{MediaLocator, PlayerEvent};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::*;
use crate::tui::app::NavOp;
use crate::tui::event::AppEvent;
use crate::tui::fixtures::tracks;
use crate::tui::view::{Content, View};

/// App con la biblioteca de prueba y la tercera pista sonando a 1:05 de 5:55.
fn playing_app() -> App {
    let mut app = App::new(0.8, "C:/config/play/config.toml".into());
    app.track_count = 5;
    app.apply_loaded(View::Songs, NavOp::Reset, Content::Tracks(tracks()));
    let now = Instant::now();
    app.list.select(2, 5);
    app.update(AppEvent::Term(key_enter()), now);
    for ev in [
        PlayerEvent::Started {
            locator: MediaLocator::File("x".into()),
            duration: Some(Duration::from_secs(355)),
        },
        PlayerEvent::Position(Duration::from_secs(65)),
    ] {
        app.update(AppEvent::Player(ev), now);
    }
    app.list.select(3, 5);
    app
}

fn key_enter() -> ratatui::crossterm::event::Event {
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
}

fn key_char(c: char) -> ratatui::crossterm::event::Event {
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
}

fn type_keys(app: &mut App, text: &str) {
    for c in text.chars() {
        app.update(AppEvent::Term(key_char(c)), Instant::now());
    }
}

/// Niveles fijos para que el snapshot no dependa de la FFT.
fn inject_levels(app: &mut App, bands: usize) {
    use crate::tui::viz::Peak;
    app.viz.levels = (0..bands)
        .map(|i| ((i as f32 * 0.37).sin() * 0.5 + 0.5) * (1.0 - i as f32 / bands as f32 * 0.6))
        .collect();
    app.viz.peaks = app
        .viz
        .levels
        .iter()
        .map(|&l| {
            let mut p = Peak::default();
            p.level = (l + 0.15).min(1.0);
            p
        })
        .collect();
}

fn draw(app: &mut App, w: u16, h: u16) -> Terminal<TestBackend> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| render(app, f)).unwrap();
    t
}

#[test]
fn ancho_160x45() {
    let mut app = playing_app();
    insta::assert_snapshot!(draw(&mut app, 160, 45).backend());
}

#[test]
fn medio_100x30() {
    let mut app = playing_app();
    insta::assert_snapshot!(draw(&mut app, 100, 30).backend());
}

#[test]
fn estrecho_60x20() {
    let mut app = playing_app();
    insta::assert_snapshot!(draw(&mut app, 60, 20).backend());
}

#[test]
fn biblioteca_vacia() {
    let mut app = App::new(1.0, "C:/config/play/config.toml".into());
    insta::assert_snapshot!(draw(&mut app, 100, 30).backend());
}

#[test]
fn busqueda_abierta() {
    let mut app = playing_app();
    app.focus = Pane::Main;
    // «/» abre la búsqueda; dentro, la «q» se escribe (no sale).
    for c in "/queen".chars() {
        use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        app.update(
            AppEvent::Term(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))),
            Instant::now(),
        );
    }
    let mut t = draw(&mut app, 100, 30);
    insta::assert_snapshot!(t.backend());
    // El cursor queda tras el texto: «/ queen».
    let pos = t.get_cursor_position().unwrap();
    assert_eq!((pos.x, pos.y), (7, 29));
}

#[test]
fn el_render_registra_las_zonas_clicables() {
    let mut app = playing_app();
    draw(&mut app, 160, 45);
    let has = |t: HitTarget| app.hits.rect_of(t).is_some();
    for t in [
        HitTarget::Pane(Pane::Sidebar),
        HitTarget::SidebarItem(4),
        HitTarget::Row(0),
        HitTarget::Row(4),
        HitTarget::Header(crate::tui::hit::Column::Title),
        HitTarget::QueueRow(2),
        HitTarget::Progress,
        HitTarget::VolumeBar,
        HitTarget::PlayPause,
        HitTarget::Next,
    ] {
        assert!(has(t), "{t:?}");
    }
    // La fila 0 está justo debajo de la cabecera del panel principal.
    let row = app.hits.rect_of(HitTarget::Row(0)).unwrap();
    let header = app
        .hits
        .rect_of(HitTarget::Header(crate::tui::hit::Column::Title))
        .unwrap();
    assert_eq!(row.y, header.y + 1);

    // En el modo estrecho con el foco en la lista no hay barra lateral ni cola, pero sí pestañas.
    draw(&mut app, 60, 20);
    assert!(app.hits.rect_of(HitTarget::Pane(Pane::Sidebar)).is_none());
    assert!(app.hits.rect_of(HitTarget::Tab(Pane::Queue)).is_some());
}

#[test]
fn la_lista_se_desplaza_para_mostrar_la_seleccion() {
    let mut app = playing_app();
    let many: Vec<_> = (0..200)
        .map(|i| crate::tui::fixtures::track(i, &format!("Pista {i}"), "A", "B", 1, 60))
        .collect();
    app.apply_loaded(View::Songs, NavOp::Reset, Content::Tracks(many));
    app.list.select(150, 200);
    draw(&mut app, 160, 45);
    assert!(app.hits.rect_of(HitTarget::Row(150)).is_some());
    assert!(app.hits.rect_of(HitTarget::Row(0)).is_none());
    // Alto menos visualizador (9), reproducción (4), estado (1), bordes (2) y cabecera (1).
    assert_eq!(app.page, 45 - 9 - 4 - 1 - 2 - 1);
}

#[test]
fn no_falla_con_terminales_diminutos() {
    for (w, h) in [
        (1, 1),
        (5, 3),
        (12, 6),
        (30, 8),
        (79, 19),
        (80, 20),
        (119, 40),
        (120, 10),
    ] {
        let mut app = playing_app();
        draw(&mut app, w, h);
        for c in ['?', 'v'] {
            // Con la ayuda y luego con la paleta abiertas.
            app.update(AppEvent::Term(key_char(c)), Instant::now());
            draw(&mut app, w, h);
            app.overlay = None;
        }
        app.update(AppEvent::Term(key_char(':')), Instant::now());
        app.info("un mensaje bastante largo para que no quepa en una sola línea del toast");
        draw(&mut app, w, h);
        let mut app = App::new(1.0, "c".into());
        app.update(AppEvent::Term(key_enter()), Instant::now());
        draw(&mut app, w, h);
    }
}

#[test]
fn visualizador_barras_160x45() {
    let mut app = playing_app();
    inject_levels(&mut app, 53);
    insta::assert_snapshot!(draw(&mut app, 160, 45).backend());
    assert_eq!(app.viz.bands, 53);
    assert!(app.hits.rect_of(HitTarget::Visualizer).is_some());
    assert!(app.hits.rect_of(HitTarget::Cover).is_some());
}

#[test]
fn visualizador_espejo_160x45() {
    let mut app = playing_app();
    app.viz.mode = crate::tui::viz::VizMode::Mirror;
    inject_levels(&mut app, 53);
    insta::assert_snapshot!(draw(&mut app, 160, 45).backend());
}

#[test]
fn ayuda_100x30() {
    let mut app = playing_app();
    type_keys(&mut app, "?");
    insta::assert_snapshot!(draw(&mut app, 100, 30).backend());
}

#[test]
fn ayuda_ancha_160x45() {
    let mut app = playing_app();
    type_keys(&mut app, "?");
    insta::assert_snapshot!(draw(&mut app, 160, 45).backend());
}

#[test]
fn paleta_filtrada_100x30() {
    let mut app = playing_app();
    type_keys(&mut app, ":th");
    let t = draw(&mut app, 100, 30);
    insta::assert_snapshot!(t.backend());
    assert!(app.hits.rect_of(HitTarget::PaletteItem(0)).is_some());
}

#[test]
fn paleta_con_error() {
    let mut app = playing_app();
    type_keys(&mut app, ":volume 900");
    app.update(AppEvent::Term(key_enter()), Instant::now());
    insta::assert_snapshot!(draw(&mut app, 100, 30).backend());
}

#[test]
fn toasts_apilados() {
    let mut app = playing_app();
    app.info("Escaneo terminado: 3 nuevas · 0 actualizadas · 0 eliminadas");
    app.error("audio: no se pudo abrir el dispositivo de salida porque está ocupado por otra aplicación");
    insta::assert_snapshot!(draw(&mut app, 100, 30).backend());
    assert!(app.hits.rect_of(HitTarget::Toast(1)).is_some());
}

fn playlist(id: i64, name: &str, n: u32, mins: u64) -> play_core::Playlist {
    play_core::Playlist {
        id,
        name: name.into(),
        created_at: 0,
        tracks: n,
        duration: Duration::from_secs(60 * mins),
    }
}

#[test]
fn playlists_160x45() {
    let mut app = playing_app();
    app.root = 5;
    app.sidebar.select(5, 6);
    app.apply_loaded(
        View::Playlists,
        NavOp::Reset,
        Content::Playlists(vec![
            playlist(1, "Para correr", 42, 171),
            playlist(2, "Queen esencial", 12, 58),
            playlist(3, "Vacía", 0, 0),
        ]),
    );
    app.list.select(1, 3);
    insta::assert_snapshot!(draw(&mut app, 160, 45).backend());
}

#[test]
fn cola_shuffle_repeat_160x45() {
    let mut app = playing_app();
    // Semilla fija para que el orden aleatorio no cambie entre ejecuciones.
    let mut q = play_core::Queue::with_seed(7);
    q.replace(tracks(), 2);
    app.queue = q;
    type_keys(&mut app, "sr");
    app.toasts = Default::default();
    // Arrastrando la primera fila de la cola sobre la cuarta.
    app.drag = Some(crate::tui::app::RowDrag {
        pane: Pane::Queue,
        from: 1,
        over: 3,
    });
    insta::assert_snapshot!(draw(&mut app, 160, 45).backend());
    for target in [HitTarget::Shuffle, HitTarget::Repeat] {
        assert!(app.hits.rect_of(target).is_some(), "{target:?}");
    }
}

#[test]
fn confirmacion_100x30() {
    let mut app = playing_app();
    app.confirm(
        "¿Borrar la playlist «Queen esencial»? (12 pistas)",
        crate::tui::app::Action::PlaylistDelete(2),
    );
    insta::assert_snapshot!(draw(&mut app, 100, 30).backend());
}

#[test]
fn fuentes_en_la_barra_lateral_100x30() {
    use play_plugin_host::PluginStatus;
    use play_plugin_host::proto::InitializeResult;

    use crate::tui::app::Source;

    let mut app = playing_app();
    app.sources = vec![
        Source {
            name: "echo".into(),
            status: PluginStatus::Ready(InitializeResult {
                name: "echo".into(),
                version: "1".into(),
                capabilities: vec![],
            }),
        },
        Source {
            name: "radio".into(),
            status: PluginStatus::Starting,
        },
        Source {
            name: "youtube".into(),
            status: PluginStatus::Failed("falta yt-dlp".into()),
        },
    ];
    app.apply_loaded(View::Source("youtube".into()), NavOp::Reset, Content::default());
    app.root = 8;
    insta::assert_snapshot!(draw(&mut app, 100, 30).backend());
}

#[test]
fn descargas_100x30() {
    use play_plugin_host::PluginStatus;

    use crate::tui::app::downloads::Job;
    use crate::tui::app::{JobState, Source};

    let mut app = playing_app();
    app.sources = vec![Source {
        name: "youtube".into(),
        status: PluginStatus::Starting,
    }];
    app.downloads.config.dir = "C:/Música/YouTube".into();
    let states = [
        (
            "Daft Punk - One More Time",
            JobState::Running {
                pct: Some(42.0),
                msg: Some("descargando".into()),
            },
        ),
        ("Justice - D.A.N.C.E.", JobState::Queued),
        (
            "Air - La femme d'argent",
            JobState::Done("C:/Música/YouTube/Air/La femme d'argent.opus".into()),
        ),
        (
            "Cassius - 1999",
            JobState::Failed("HTTP Error 403: Forbidden".into()),
        ),
        ("Phoenix - 1901", JobState::Cancelled),
    ];
    for (i, (title, state)) in states.into_iter().enumerate() {
        app.downloads.jobs.push(Job {
            job: i as u64 + 1,
            track: 100 + i as i64,
            plugin: "youtube".into(),
            uri: format!("yt:{i}"),
            title: title.into(),
            state,
        });
    }
    let content = app.downloads_content();
    app.apply_loaded(View::Downloads, NavOp::Reset, content);
    app.root = app.downloads_index();
    insta::assert_snapshot!(draw(&mut app, 100, 30).backend());
}

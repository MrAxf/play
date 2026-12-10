use std::time::{Duration, Instant};

use play_audio::{MediaLocator, PlaybackStatus, PlayerEvent, VOLUME_MAX};
use play_core::{ArtistSummary, ScanEvent, ScanStats};
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use super::*;
use crate::tui::fixtures::tracks;
use crate::tui::toast::Level;
use crate::tui::viz::VizMode;

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Term(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

fn ch(c: char) -> AppEvent {
    key(KeyCode::Char(c))
}

fn mouse(kind: MouseEventKind, x: u16, y: u16) -> AppEvent {
    AppEvent::Term(Event::Mouse(MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    }))
}

fn click(x: u16, y: u16) -> AppEvent {
    mouse(MouseEventKind::Down(MouseButton::Left), x, y)
}

/// App con la vista «Canciones» cargada con las pistas de prueba.
fn app_with_tracks() -> App {
    let mut app = App::new(1.0, "config.toml".into());
    app.apply_loaded(View::Songs, NavOp::Reset, Content::Tracks(tracks()));
    app
}

fn play(path_of: usize) -> Action {
    Action::Play(MediaLocator::File(tracks()[path_of].path.clone().unwrap()))
}

fn started(app: &mut App, secs: u64) {
    let now = Instant::now();
    app.update(
        AppEvent::Player(PlayerEvent::Started {
            locator: MediaLocator::File("x".into()),
            duration: Some(Duration::from_secs(secs)),
        }),
        now,
    );
}

#[test]
fn enter_reproduce_y_al_terminar_sigue_la_siguiente() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(ch('j'), now);
    assert_eq!(app.update(key(KeyCode::Enter), now), [play(1)]);
    started(&mut app, 68);
    assert_eq!(app.player.status, PlaybackStatus::Playing);
    assert_eq!(app.current_track().map(|t| t.id), Some(2));
    assert_eq!(app.queue_list.selected, 1, "la cola sigue a la pista actual");

    assert_eq!(
        app.update(AppEvent::Player(PlayerEvent::TrackEnded), now),
        [play(2)]
    );
    assert_eq!(app.update(ch('n'), now), [play(3)]);
    assert_eq!(app.update(ch('n'), now), [play(4)]);
    // Última pista: «siguiente» no hace nada y avisa.
    assert!(app.update(ch('n'), now).is_empty());
    assert!(app.toasts.last().is_some());
    assert!(
        app.update(AppEvent::Player(PlayerEvent::TrackEnded), now)
            .is_empty()
    );
}

#[test]
fn las_teclas_soltadas_se_ignoran() {
    let mut app = app_with_tracks();
    let mut ev = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
    ev.kind = KeyEventKind::Release;
    app.update(AppEvent::Term(Event::Key(ev)), Instant::now());
    assert_eq!(app.list.selected, 0);
}

#[test]
fn anterior_reinicia_o_retrocede() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.list.select(2, 5);
    app.update(key(KeyCode::Enter), now);
    started(&mut app, 355);
    app.update(
        AppEvent::Player(PlayerEvent::Position(Duration::from_secs(10))),
        now,
    );
    assert_eq!(app.update(ch('p'), now), [Action::Seek(Duration::ZERO)]);
    app.update(
        AppEvent::Player(PlayerEvent::Position(Duration::from_secs(1))),
        now,
    );
    assert_eq!(app.update(ch('p'), now), [play(1)]);
}

#[test]
fn espacio_alterna_pausa_o_empieza() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    // Parado y sin nada en la cola: reproduce la selección.
    assert_eq!(app.update(ch(' '), now), [play(0)]);
    started(&mut app, 223);
    assert_eq!(app.update(ch(' '), now), [Action::TogglePause]);
    assert!(app.update(key(KeyCode::Right), now) == [Action::SeekRelative(SEEK_STEP_MS)]);
}

#[test]
fn una_pista_que_no_abre_salta_a_la_siguiente() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(key(KeyCode::Enter), now);
    let acts = app.update(
        AppEvent::Player(PlayerEvent::Error("no se pudo abrir".into())),
        now,
    );
    assert_eq!(acts, [play(1)]);
    assert_eq!(app.toasts.last().unwrap().level, Level::Error);
    // Un error con la pista ya sonando (p. ej. un seek) no salta.
    started(&mut app, 68);
    let acts = app.update(AppEvent::Player(PlayerEvent::Error("seek".into())), now);
    assert!(acts.is_empty());
}

#[test]
fn navegar_entra_y_vuelve_restaurando_la_seleccion() {
    let mut app = App::new(1.0, String::new());
    let now = Instant::now();
    let artists = Content::Artists(
        ["Björk", "Queen", "Los Raros"]
            .map(|n| ArtistSummary {
                name: Some(n.into()),
                albums: 1,
                tracks: 1,
            })
            .to_vec(),
    );
    assert_eq!(
        app.update(ch('2'), now),
        [Action::Load {
            view: View::Artists,
            op: NavOp::Reset
        }]
    );
    app.apply_loaded(View::Artists, NavOp::Reset, artists.clone());
    app.update(ch('j'), now);
    let acts = app.update(key(KeyCode::Enter), now);
    let child = View::ArtistAlbums(Some("Queen".into()));
    assert_eq!(
        acts,
        [Action::Load {
            view: child.clone(),
            op: NavOp::Push
        }]
    );
    app.apply_loaded(child, NavOp::Push, Content::Tracks(tracks()));
    assert_eq!(app.nav.len(), 2);
    assert_eq!(app.list.selected, 0);

    let acts = app.update(key(KeyCode::Esc), now);
    assert_eq!(
        acts,
        [Action::Load {
            view: View::Artists,
            op: NavOp::Pop
        }]
    );
    app.apply_loaded(View::Artists, NavOp::Pop, artists);
    assert_eq!(app.nav.len(), 1);
    assert_eq!(app.list.selected, 1, "vuelve a seleccionar «Queen»");
    // En la raíz, Esc no hace nada.
    assert!(app.update(key(KeyCode::Esc), now).is_empty());
}

#[test]
fn busqueda_con_debounce_y_cancelacion() {
    let mut app = app_with_tracks();
    let t0 = Instant::now();
    app.update(ch('/'), t0);
    assert!(app.search.is_some());
    // Mientras se escribe, «q» no sale y la búsqueda espera al debounce.
    assert!(app.update(ch('q'), t0).is_empty());
    assert!(app.update(ch('u'), t0).is_empty());
    assert!(!app.quit);
    assert!(
        app.update(AppEvent::Tick, t0 + Duration::from_millis(50))
            .is_empty()
    );
    let acts = app.update(AppEvent::Tick, t0 + SEARCH_DEBOUNCE);
    let results = View::Results("qu".into());
    assert_eq!(
        acts,
        [Action::Load {
            view: results.clone(),
            op: NavOp::Push
        }]
    );
    app.apply_loaded(results, NavOp::Push, Content::Tracks(tracks()[..1].to_vec()));

    // Otra tecla: sustituye los resultados en vez de apilar.
    let t1 = t0 + Duration::from_secs(1);
    app.update(ch('e'), t1);
    let acts = app.update(AppEvent::Tick, t1 + SEARCH_DEBOUNCE);
    assert!(matches!(
        &acts[..],
        [Action::Load {
            op: NavOp::ReplaceTop,
            ..
        }]
    ));

    // Esc cierra y vuelve a la vista anterior.
    let acts = app.update(key(KeyCode::Esc), t1);
    assert!(app.search.is_none());
    assert_eq!(
        acts,
        [Action::Load {
            view: View::Songs,
            op: NavOp::Pop
        }]
    );
}

#[test]
fn enter_en_la_busqueda_la_lanza_ya_y_enfoca_la_lista() {
    let mut app = app_with_tracks();
    app.focus = Pane::Sidebar;
    let now = Instant::now();
    app.update(ch('/'), now);
    app.update(ch('x'), now);
    let acts = app.update(key(KeyCode::Enter), now);
    assert!(matches!(&acts[..], [Action::Load { view: View::Results(q), op: NavOp::Push }] if q == "x"));
    assert!(app.search.is_none());
    assert_eq!(app.focus, Pane::Main);
}

#[test]
fn una_busqueda_fallida_no_cambia_la_vista() {
    let mut app = app_with_tracks();
    app.load_failed("campo desconocido".into());
    assert_eq!(app.view(), &View::Songs);
    assert_eq!(app.content.len(), 5);
    assert_eq!(app.toasts.last().unwrap().level, Level::Error);
}

#[test]
fn doble_clic_en_una_fila_reproduce() {
    let mut app = app_with_tracks();
    app.hits
        .push(Rect::new(0, 0, 50, 20), HitTarget::Pane(Pane::Main));
    app.hits.push(Rect::new(0, 3, 50, 1), HitTarget::Row(2));
    app.focus = Pane::Sidebar;
    let t0 = Instant::now();
    assert!(app.update(click(5, 3), t0).is_empty());
    assert_eq!((app.focus, app.list.selected), (Pane::Main, 2));
    assert_eq!(
        app.update(click(6, 3), t0 + Duration::from_millis(200)),
        [play(2)]
    );
    // Dos clics separados no cuentan como doble.
    let t1 = t0 + Duration::from_secs(5);
    assert!(app.update(click(5, 3), t1).is_empty());
    assert!(app.update(click(5, 3), t1 + DOUBLE_CLICK * 2).is_empty());
}

#[test]
fn arrastrar_el_progreso_salta_al_soltar() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(key(KeyCode::Enter), now);
    started(&mut app, 100);
    app.hits.push(Rect::new(10, 20, 11, 1), HitTarget::Progress);
    assert!(app.update(click(15, 20), now).is_empty());
    assert_eq!(app.seek_drag, Some(Duration::from_secs(50)));
    app.update(mouse(MouseEventKind::Drag(MouseButton::Left), 18, 25), now);
    assert_eq!(app.shown_position(), Duration::from_secs(80));
    let acts = app.update(mouse(MouseEventKind::Up(MouseButton::Left), 18, 25), now);
    assert_eq!(acts, [Action::Seek(Duration::from_secs(80))]);
    assert!(app.seek_drag.is_none());
}

#[test]
fn raton_sobre_el_volumen() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.hits.push(Rect::new(0, 0, 20, 1), HitTarget::Volume);
    app.hits.push(Rect::new(4, 0, 11, 1), HitTarget::VolumeBar);
    let acts = app.update(mouse(MouseEventKind::ScrollUp, 1, 0), now);
    assert_eq!(acts, [Action::Volume(1.05)]);
    assert_eq!(app.update(click(14, 0), now), [Action::Volume(VOLUME_MAX)]);
    assert_eq!(
        app.update(click(4, 0), now + DOUBLE_CLICK * 2),
        [Action::Volume(0.0)]
    );
    // El volumen no baja de 0.
    assert_eq!(app.update(ch('-'), now), [Action::Volume(0.0)]);
}

#[test]
fn la_rueda_desplaza_sin_mover_la_seleccion() {
    let mut app = app_with_tracks();
    app.page = 2;
    app.hits
        .push(Rect::new(0, 0, 50, 20), HitTarget::Pane(Pane::Main));
    app.update(mouse(MouseEventKind::ScrollDown, 1, 1), Instant::now());
    assert_eq!((app.list.selected, app.list.offset), (0, 3));
    app.list.fit(5, 2);
    assert_eq!(
        app.list.offset, 3,
        "fit no devuelve la vista a la selección tras la rueda"
    );
    app.update(ch('j'), Instant::now());
    app.list.fit(5, 2);
    assert_eq!((app.list.selected, app.list.offset), (1, 1));
}

#[test]
fn ordenar_por_columna_conserva_la_seleccion() {
    let mut app = app_with_tracks();
    app.list.select(2, 5); // Bohemian Rhapsody
    app.hits
        .push(Rect::new(0, 0, 10, 1), HitTarget::Header(Column::Title));
    app.update(click(1, 0), Instant::now());
    assert_eq!(app.sort, Some((Column::Title, true)));
    let titles = |app: &App| match &app.content {
        Content::Tracks(v) => v.iter().map(|t| t.display_title()).collect::<Vec<_>>(),
        _ => unreachable!(),
    };
    assert_eq!(titles(&app)[0], "Bohemian Rhapsody");
    assert_eq!(app.list.selected, 0);
    // Segundo clic (aunque sea rápido): orden inverso, no «doble clic».
    app.update(click(1, 0), Instant::now());
    assert_eq!(app.sort, Some((Column::Title, false)));
    assert_eq!(titles(&app)[0], "Lazing on a Sunday Afternoon");
    assert_eq!(app.list.selected, 4);

    // Por duración, de menor a mayor.
    app.hits
        .push(Rect::new(20, 0, 5, 1), HitTarget::Header(Column::Duration));
    app.update(click(21, 0), Instant::now() + DOUBLE_CLICK * 2);
    assert_eq!(titles(&app)[0], "Lazing on a Sunday Afternoon");
}

#[test]
fn recargar_conserva_la_seleccion_y_el_orden() {
    let mut app = app_with_tracks();
    app.toggle_sort(Column::Duration);
    app.list.select(4, 5);
    let selected_id = match &app.content {
        Content::Tracks(v) => v[4].id,
        _ => unreachable!(),
    };
    let mut fresh = tracks();
    fresh.retain(|t| t.id != 1);
    app.apply_loaded(View::Songs, NavOp::Reload, Content::Tracks(fresh));
    let Content::Tracks(v) = &app.content else {
        unreachable!()
    };
    assert_eq!(v[app.list.selected].id, selected_id);
    assert!(v.windows(2).all(|w| w[0].meta.duration <= w[1].meta.duration));
}

#[test]
fn el_fin_del_escaneo_recarga_la_vista() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(AppEvent::Scan(ScanEvent::Started { total: 10 }), now);
    app.update(
        AppEvent::Scan(ScanEvent::Progress {
            done: 4,
            total: 10,
            path: "x".into(),
        }),
        now,
    );
    assert_eq!(app.scan.map(|s| (s.done, s.total)), Some((4, 10)));
    let acts = app.update(AppEvent::Scan(ScanEvent::Finished(ScanStats::default())), now);
    assert_eq!(
        acts,
        [Action::Load {
            view: View::Songs,
            op: NavOp::Reload
        }]
    );
    assert!(app.scan.is_none());
    assert_eq!(app.update(ch('R'), now), [Action::Rescan]);
}

#[test]
fn foco_con_tab_y_salir() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(key(KeyCode::Tab), now);
    assert_eq!(app.focus, Pane::Queue);
    app.update(key(KeyCode::BackTab), now);
    app.update(ch('h'), now);
    assert_eq!(app.focus, Pane::Sidebar);
    // Enter en la barra lateral abre la vista y pasa el foco a la lista.
    app.update(ch('j'), now);
    let acts = app.update(key(KeyCode::Enter), now);
    assert!(matches!(
        &acts[..],
        [Action::Load {
            view: View::Artists,
            ..
        }]
    ));
    assert_eq!(app.focus, Pane::Main);
    assert_eq!(app.update(ch('q'), now), [Action::Quit]);
    assert!(app.quit);
    let mut app = app_with_tracks();
    let ctrl_c = AppEvent::Term(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    )));
    app.update(ch('/'), now);
    assert_eq!(app.update(ctrl_c, now), [Action::Quit]);
}

#[test]
fn los_mensajes_caducan() {
    let mut app = app_with_tracks();
    app.info("hola");
    let at = app.toasts.last().unwrap().at;
    app.update(AppEvent::Tick, at + Duration::from_secs(1));
    assert!(app.toasts.last().is_some());
    app.update(AppEvent::Tick, at + Duration::from_secs(60));
    assert!(app.toasts.is_empty());
}

// ---------------------------------------------------------------- fase 4: overlays y visualizador

#[test]
fn la_ayuda_se_abre_y_se_cierra() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(ch('?'), now);
    assert!(matches!(app.overlay, Some(Overlay::Help { scroll: 0 })));
    // Con la ayuda abierta, `j` la desplaza y no mueve la lista; `q` no sale.
    app.update(ch('j'), now);
    assert_eq!(app.list.selected, 0);
    assert!(matches!(app.overlay, Some(Overlay::Help { scroll: 1 })));
    assert!(app.update(ch('q'), now).is_empty());
    assert!(app.overlay.is_none() && !app.quit);
    app.update(ch('?'), now);
    app.update(key(KeyCode::Esc), now);
    assert!(app.overlay.is_none());
}

#[test]
fn clic_fuera_de_un_overlay_lo_cierra() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(ch(':'), now);
    app.hits.push(Rect::new(0, 0, 100, 30), HitTarget::Backdrop);
    app.hits.push(Rect::new(10, 5, 50, 6), HitTarget::Overlay);
    app.update(click(20, 6), now);
    assert!(app.overlay.is_some(), "dentro no se cierra");
    app.update(click(1, 1), now + Duration::from_secs(1));
    assert!(app.overlay.is_none());
}

#[test]
fn v_cambia_el_visualizador_y_lo_guarda() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    assert_eq!(app.viz.mode, VizMode::Bars);
    assert_eq!(app.update(ch('v'), now), [Action::SaveSettings]);
    assert_eq!(app.viz.mode, VizMode::Mirror);
    for _ in 0..3 {
        app.update(ch('v'), now);
    }
    assert_eq!(app.viz.mode, VizMode::Bars);
}

#[test]
fn clic_en_un_toast_lo_cierra() {
    let mut app = app_with_tracks();
    app.info("hola");
    let id = app.toasts.last().unwrap().id;
    app.hits.push(Rect::new(50, 0, 20, 3), HitTarget::Toast(id));
    app.update(click(55, 1), Instant::now());
    assert!(app.toasts.is_empty());
}

#[test]
fn la_paleta_ejecuta_comandos() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    let type_str = |app: &mut App, s: &str| {
        for c in s.chars() {
            app.update(ch(c), now);
        }
    };
    // Tab completa el nombre del comando y luego el argumento.
    type_str(&mut app, ":the");
    app.update(key(KeyCode::Tab), now);
    type_str(&mut app, "gru");
    app.update(key(KeyCode::Tab), now);
    match &app.overlay {
        Some(Overlay::Palette(p)) => assert_eq!(p.input.text(), "theme gruvbox"),
        o => panic!("{o:?}"),
    }
    assert_eq!(app.update(key(KeyCode::Enter), now), [Action::SaveSettings]);
    assert!(app.overlay.is_none());
    assert_eq!(app.theme.name, "gruvbox");

    // Un argumento inválido deja la paleta abierta con el error.
    type_str(&mut app, ":theme nada");
    assert!(app.update(key(KeyCode::Enter), now).is_empty());
    match &app.overlay {
        Some(Overlay::Palette(p)) => assert!(p.error.as_deref().unwrap().contains("nada")),
        o => panic!("{o:?}"),
    }
    assert_eq!(app.theme.name, "gruvbox");
    app.update(key(KeyCode::Esc), now);

    // Un comando sin argumentos se ejecuta con Enter sobre la selección; `help` abre la ayuda.
    type_str(&mut app, ":hel");
    app.update(key(KeyCode::Enter), now);
    assert!(matches!(app.overlay, Some(Overlay::Help { .. })));
    app.update(key(KeyCode::Esc), now);

    // Uno que necesita argumento solo completa el nombre.
    type_str(&mut app, ":vol");
    assert!(app.update(key(KeyCode::Enter), now).is_empty());
    type_str(&mut app, "50");
    assert_eq!(app.update(key(KeyCode::Enter), now), [Action::Volume(0.5)]);

    type_str(&mut app, ":view artistas");
    assert_eq!(
        app.update(key(KeyCode::Enter), now),
        [Action::Load {
            view: View::Artists,
            op: NavOp::Reset
        }]
    );
}

#[test]
fn pide_la_caratula_al_empezar_una_pista() {
    let mut app = app_with_tracks();
    app.cover.picker = Some(ratatui_image::picker::Picker::halfblocks());
    let now = Instant::now();
    // La pista 1 no tiene carátula: no se pide nada.
    app.update(key(KeyCode::Enter), now);
    assert!(app.update(started_ev(), now).is_empty());
    let mut tracks = tracks();
    tracks[1].meta.has_cover = true;
    app.apply_loaded(View::Songs, NavOp::Reset, Content::Tracks(tracks));
    app.list.select(1, 5);
    app.update(key(KeyCode::Enter), now);
    let actions = app.update(started_ev(), now);
    assert!(
        matches!(actions.as_slice(), [Action::LoadCover(2, _)]),
        "{actions:?}"
    );
    // La misma pista otra vez no vuelve a pedirla.
    assert!(app.update(started_ev(), now).is_empty());
}

fn started_ev() -> AppEvent {
    AppEvent::Player(PlayerEvent::Started {
        locator: MediaLocator::File("x".into()),
        duration: None,
    })
}

fn ids(app: &App) -> Vec<i64> {
    app.queue.iter().map(|t| t.id).collect()
}

fn ended() -> AppEvent {
    AppEvent::Player(PlayerEvent::TrackEnded)
}

fn playlist(id: i64, name: &str, n: u32) -> play_core::Playlist {
    play_core::Playlist {
        id,
        name: name.into(),
        created_at: 0,
        tracks: n,
        duration: Duration::from_secs(60 * u64::from(n)),
    }
}

/// App con la playlist 7 («Favoritas») abierta con las pistas de prueba.
fn app_with_playlist() -> App {
    let mut app = App::new(1.0, "config.toml".into());
    app.apply_loaded(
        View::Playlists,
        NavOp::Reset,
        Content::Playlists(vec![playlist(7, "Favoritas", 5)]),
    );
    app.apply_loaded(
        View::PlaylistTracks(7, "Favoritas".into()),
        NavOp::Push,
        Content::Tracks(tracks()),
    );
    app
}

#[test]
fn shuffle_y_repeat_con_teclas_y_clic() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    assert_eq!(app.update(ch('s'), now), [Action::SaveQueue]);
    assert!(app.queue.shuffle());
    assert_eq!(app.update(ch('r'), now), [Action::SaveQueue]);
    assert_eq!(app.queue.repeat(), Repeat::All);
    app.hits.push(Rect::new(0, 0, 2, 1), HitTarget::Shuffle);
    app.hits.push(Rect::new(3, 0, 2, 1), HitTarget::Repeat);
    app.update(click(0, 0), now);
    assert!(!app.queue.shuffle());
    app.update(click(3, 0), now);
    assert_eq!(app.queue.repeat(), Repeat::One);
}

#[test]
fn repeat_al_terminar_la_pista() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.list.select(4, 5);
    app.update(key(KeyCode::Enter), now);
    // Sin repeat, al acabar la última no sigue.
    assert!(app.update(ended(), now).is_empty());
    app.update(ch('r'), now); // All
    assert_eq!(app.update(ended(), now), [play(0)]);
    app.update(ch('r'), now); // One
    assert_eq!(app.update(ended(), now), [play(0)]);
    // «Siguiente» a mano sí avanza.
    assert_eq!(app.update(ch('n'), now), [play(1)]);
}

#[test]
fn a_anade_pistas_o_colecciones_a_la_cola() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(ch('j'), now);
    assert!(app.update(ch('a'), now).is_empty());
    assert_eq!(ids(&app), [2]);
    // Sobre un álbum se carga la colección entera.
    let albums = Content::Albums(vec![play_core::AlbumSummary {
        artist: Some("Queen".into()),
        title: Some("A Night at the Opera".into()),
        year: Some(1975),
        tracks: 3,
        duration: Duration::from_secs(600),
    }]);
    app.apply_loaded(View::Albums, NavOp::Reset, albums);
    let acts = app.update(ch('a'), now);
    let view = View::AlbumTracks {
        artist: Some("Queen".into()),
        album: Some("A Night at the Opera".into()),
    };
    assert_eq!(
        acts,
        [Action::Collect {
            view: view.clone(),
            then: CollectThen::Append
        }]
    );
    assert!(
        app.apply_collected(tracks()[..3].to_vec(), CollectThen::Append)
            .is_empty()
    );
    assert_eq!(ids(&app), [2, 1, 2, 3]);
    // `A` la reproduce en aleatorio.
    assert_eq!(
        app.update(ch('A'), now),
        [Action::Collect {
            view,
            then: CollectThen::PlayShuffled
        }]
    );
    let acts = app.apply_collected(tracks(), CollectThen::PlayShuffled);
    assert!(matches!(acts.as_slice(), [Action::Play(_)]));
    assert_eq!(app.queue.len(), 5);
    assert!(!app.queue.shuffle(), "A no activa el modo aleatorio");
    // Añadir a una playlist.
    assert_eq!(
        app.apply_collected(tracks()[..2].to_vec(), CollectThen::AddToPlaylist("X".into())),
        [Action::PlaylistAdd {
            name: "X".into(),
            tracks: vec![1, 2]
        }]
    );
}

#[test]
fn reordenar_y_quitar_en_la_cola() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(key(KeyCode::Enter), now); // cola 1..5, suena la 1
    app.focus = Pane::Queue;
    app.queue_list.select(0, 5);
    app.update(ch('J'), now);
    assert_eq!(ids(&app), [2, 1, 3, 4, 5]);
    assert_eq!(app.queue_list.selected, 1);
    assert_eq!(app.current_track().map(|t| t.id), Some(1));
    app.update(ch('K'), now);
    assert_eq!(ids(&app), [1, 2, 3, 4, 5]);
    app.queue_list.select(2, 5);
    app.update(ch('x'), now);
    assert_eq!(ids(&app), [1, 2, 4, 5]);
}

#[test]
fn arrastrar_en_la_cola() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.update(key(KeyCode::Enter), now);
    for i in 0..5u16 {
        app.hits
            .push(Rect::new(0, i, 30, 1), HitTarget::QueueRow(i as usize));
    }
    app.update(click(1, 0), now);
    app.update(mouse(MouseEventKind::Drag(MouseButton::Left), 1, 3), now);
    assert_eq!(
        app.drag,
        Some(RowDrag {
            pane: Pane::Queue,
            from: 0,
            over: 3
        })
    );
    app.update(mouse(MouseEventKind::Up(MouseButton::Left), 1, 3), now);
    assert_eq!(ids(&app), [2, 3, 4, 1, 5]);
    assert_eq!(app.drag, None);
    // Un clic sin arrastrar no mueve nada.
    let later = now + DOUBLE_CLICK * 2;
    app.update(click(1, 2), later);
    app.update(mouse(MouseEventKind::Up(MouseButton::Left), 1, 2), later);
    assert_eq!(ids(&app), [2, 3, 4, 1, 5]);
}

#[test]
fn reordenar_y_quitar_en_una_playlist() {
    let mut app = app_with_playlist();
    let now = Instant::now();
    assert_eq!(
        app.update(ch('J'), now),
        [Action::PlaylistMove {
            id: 7,
            from: 0,
            to: 1
        }]
    );
    assert_eq!(app.list.selected, 1);
    assert!(matches!(&app.content, Content::Tracks(v) if v[1].id == 1));
    assert_eq!(
        app.update(ch('x'), now),
        [Action::PlaylistRemove { id: 7, pos: 1 }]
    );
    assert_eq!(app.content.len(), 4);
    // En una playlist no se ordena por columnas.
    app.hits
        .push(Rect::new(0, 0, 10, 1), HitTarget::Header(Column::Title));
    app.update(click(1, 0), now);
    assert_eq!(app.sort, None);
    // Arrastre de filas.
    for i in 0..4u16 {
        app.hits
            .push(Rect::new(0, 2 + i, 30, 1), HitTarget::Row(i as usize));
    }
    let later = now + DOUBLE_CLICK * 2;
    app.update(click(1, 5), later);
    app.update(mouse(MouseEventKind::Drag(MouseButton::Left), 1, 2), later);
    assert_eq!(
        app.update(mouse(MouseEventKind::Up(MouseButton::Left), 1, 2), later),
        [Action::PlaylistMove {
            id: 7,
            from: 3,
            to: 0
        }]
    );
}

#[test]
fn borrar_una_playlist_pide_confirmacion() {
    let mut app = App::new(1.0, String::new());
    let now = Instant::now();
    app.apply_loaded(
        View::Playlists,
        NavOp::Reset,
        Content::Playlists(vec![playlist(3, "Vieja", 2)]),
    );
    assert!(app.update(ch('x'), now).is_empty());
    assert!(matches!(app.overlay, Some(Overlay::Confirm { .. })));
    // Otras teclas no hacen nada; «n» cancela.
    assert!(app.update(ch('j'), now).is_empty());
    assert!(app.update(ch('n'), now).is_empty());
    assert!(app.overlay.is_none());
    app.update(ch('x'), now);
    assert_eq!(app.update(ch('s'), now), [Action::PlaylistDelete(3)]);
    assert!(app.overlay.is_none());
}

#[test]
fn cambios_en_las_playlists_recargan_o_salen() {
    let mut app = app_with_playlist();
    // Renombrada: la ruta sigue al nombre nuevo y se recarga.
    let acts = app.playlists_changed(vec![playlist(7, "Mejores", 5)]);
    assert_eq!(app.view(), &View::PlaylistTracks(7, "Mejores".into()));
    assert!(matches!(
        acts.as_slice(),
        [Action::Load {
            op: NavOp::Reload,
            ..
        }]
    ));
    // Borrada: vuelve a la lista de playlists.
    let acts = app.playlists_changed(vec![]);
    assert_eq!(
        acts,
        [Action::Load {
            view: View::Playlists,
            op: NavOp::Reset
        }]
    );
}

#[test]
fn o_abre_la_paleta_para_anadir_a_una_playlist() {
    let mut app = app_with_tracks();
    let now = Instant::now();
    app.playlists = vec![playlist(1, "Favoritas", 0)];
    app.update(ch('o'), now);
    assert!(matches!(&app.overlay, Some(Overlay::Palette(p)) if p.input.text() == "playlist-add "));
    // Enter con la opción seleccionada.
    assert_eq!(
        app.update(key(KeyCode::Enter), now),
        [Action::PlaylistAdd {
            name: "Favoritas".into(),
            tracks: vec![1]
        }]
    );
}

// ---------------------------------------------------------------- plugins

mod plugin_tests {
    use play_core::Track;
    use play_plugin_host::proto::{
        Capability, InitializeResult, Item, ItemKind, Progress, ResolveResult, SearchKind, SearchParams,
        SearchResult,
    };
    use play_plugin_host::{CallError, HostEvent, PluginStatus, Reply};

    use super::*;

    fn ready() -> PluginStatus {
        PluginStatus::Ready(InitializeResult {
            name: "echo".into(),
            version: "1".into(),
            capabilities: Capability::ALL.to_vec(),
        })
    }

    fn app_with_sources() -> App {
        let mut app = app_with_tracks();
        app.sources = vec![
            Source {
                name: "echo".into(),
                status: ready(),
            },
            Source {
                name: "youtube".into(),
                status: PluginStatus::Failed("falta yt-dlp".into()),
            },
        ];
        app
    }

    fn remote(id: i64, uri: &str) -> Track {
        Track {
            id,
            path: None,
            uri: Some(uri.into()),
            source: "echo".into(),
            meta: Default::default(),
            added_at: 0,
        }
    }

    fn plugin(ev: HostEvent) -> AppEvent {
        AppEvent::Plugin(ev)
    }

    fn response(tag: u64, result: Result<Reply, CallError>) -> AppEvent {
        plugin(HostEvent::Response {
            plugin: "echo".into(),
            tag,
            result,
        })
    }

    fn tag_of(actions: &[Action]) -> u64 {
        match actions {
            [Action::PluginCall { tag, .. }] => *tag,
            other => panic!("{other:?}"),
        }
    }

    fn resolved(url: &str) -> Result<Reply, CallError> {
        Ok(Reply::Resolve(ResolveResult {
            url: url.into(),
            ..Default::default()
        }))
    }

    #[test]
    fn la_barra_lateral_incluye_las_fuentes() {
        let mut app = app_with_sources();
        let now = Instant::now();
        // Raíces, dos fuentes y «Descargas».
        assert_eq!(app.sidebar_len(), ROOTS.len() + 3);
        app.focus = Pane::Sidebar;
        app.update(key(KeyCode::End), now);
        assert_eq!(app.sidebar.selected, ROOTS.len() + 2);
        assert_eq!(
            app.update(key(KeyCode::Enter), now),
            [Action::Load {
                view: View::Downloads,
                op: NavOp::Reset,
            }]
        );
        app.focus = Pane::Sidebar;
        app.update(ch('k'), now);
        app.update(ch('k'), now);
        assert_eq!(
            app.update(key(KeyCode::Enter), now),
            [Action::Load {
                view: View::Source("echo".into()),
                op: NavOp::Reset,
            }]
        );
        assert_eq!(app.root, ROOTS.len());
    }

    #[test]
    fn buscar_en_una_fuente_solo_con_enter() {
        let mut app = app_with_sources();
        app.apply_loaded(View::Source("echo".into()), NavOp::Reset, Content::default());
        let now = Instant::now();
        app.update(ch('/'), now);
        for c in "hola".chars() {
            app.update(ch(c), now);
        }
        // Sin búsqueda en vivo.
        assert!(app.update(AppEvent::Tick, now + SEARCH_DEBOUNCE * 2).is_empty());
        let acts = app.update(key(KeyCode::Enter), now);
        match acts.as_slice() {
            [
                Action::PluginCall {
                    plugin,
                    call: Call::Search(SearchParams { query, .. }),
                    ..
                },
            ] => assert_eq!((plugin.as_str(), query.as_str()), ("echo", "hola")),
            other => panic!("{other:?}"),
        }
        let tag = tag_of(&acts);

        let items = vec![
            Item {
                uri: "echo:hola/1".into(),
                title: "hola #1".into(),
                duration_ms: Some(60_000),
                ..Default::default()
            },
            Item {
                uri: "echo:lista".into(),
                kind: ItemKind::Collection,
                title: "lista".into(),
                ..Default::default()
            },
        ];
        let acts = app.update(response(tag, Ok(Reply::Search(SearchResult { items }))), now);
        match acts.as_slice() {
            [
                Action::StoreRemote {
                    plugin,
                    query,
                    items,
                    op,
                },
            ] => {
                assert_eq!(
                    (plugin.as_str(), query.as_str(), *op),
                    ("echo", "hola", NavOp::Push)
                );
                // Las colecciones no son pistas: se quedan fuera.
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].duration, Some(Duration::from_secs(60)));
            }
            other => panic!("{other:?}"),
        }
        // Una respuesta repetida o desconocida se ignora.
        let again = response(tag, Ok(Reply::Search(SearchResult::default())));
        assert!(app.update(again, now).is_empty());
        assert_eq!(app.calls.pending(), 0);
    }

    #[test]
    fn buscar_en_un_plugin_caido_avisa() {
        let mut app = app_with_sources();
        assert!(
            app.plugin_search("youtube", "x")
                .unwrap_err()
                .contains("falta yt-dlp")
        );
        assert!(app.plugin_search("nadie", "x").is_err());
        assert!(app.plugin_search("echo", "  ").is_err());
    }

    #[test]
    fn reproducir_una_pista_remota_pasa_por_resolve() {
        let mut app = app_with_sources();
        let now = Instant::now();
        app.apply_loaded(
            View::Source("echo".into()),
            NavOp::Reset,
            Content::Tracks(vec![remote(10, "echo:a"), remote(11, "echo:b")]),
        );
        let acts = app.update(key(KeyCode::Enter), now);
        match acts.as_slice() {
            [
                Action::PluginCall {
                    plugin,
                    call: Call::Resolve(p),
                    ..
                },
            ] => assert_eq!((plugin.as_str(), p.uri.as_str()), ("echo", "echo:a")),
            other => panic!("{other:?}"),
        }
        let tag = tag_of(&acts);
        assert_eq!(
            app.update(response(tag, resolved("file:///m/a.flac")), now),
            [Action::Play(MediaLocator::File("/m/a.flac".into()))]
        );

        // Una URL remota se reproduce por streaming, con sus cabeceras y formato.
        let acts = app.update(ch('n'), now);
        let tag = tag_of(&acts);
        let mut r = ResolveResult {
            url: "https://x/b".into(),
            format: Some("webm".into()),
            ..Default::default()
        };
        r.headers.insert("User-Agent".into(), "play".into());
        let acts = app.update(response(tag, Ok(Reply::Resolve(r))), now);
        match acts.as_slice() {
            [Action::Play(MediaLocator::Url(m))] => {
                assert_eq!(m.url, "https://x/b");
                assert_eq!(m.format.as_deref(), Some("webm"));
                assert_eq!(m.headers.get("User-Agent").map(String::as_str), Some("play"));
            }
            other => panic!("{other:?}"),
        }
        assert!(app.loading());
        // Un esquema desconocido falla y se pasa a la siguiente.
        let tag = tag_of(&app.update(ch('p'), now));
        let acts = app.update(response(tag, resolved("rtsp://x")), now);
        assert_eq!(app.toasts.last().unwrap().level, Level::Error);
        assert!(
            matches!(acts.as_slice(), [Action::PluginCall { call: Call::Resolve(p), .. }] if p.uri == "echo:b")
        );

        // Una respuesta que llega cuando ya suena otra pista no sirve.
        let stale = tag_of(&app.update(ch('p'), now));
        let _ = tag_of(&app.update(ch('n'), now));
        assert!(app.update(response(stale, resolved("/m/a.flac")), now).is_empty());
    }

    #[test]
    fn resolve_sin_plugin_salta_a_la_siguiente() {
        let mut app = app_with_sources();
        let now = Instant::now();
        let mut broken = remote(20, "yt:x");
        broken.source = "youtube".into();
        app.apply_loaded(
            View::Songs,
            NavOp::Reset,
            Content::Tracks(vec![broken, tracks()[0].clone()]),
        );
        assert_eq!(app.update(key(KeyCode::Enter), now), [play(0)]);
        assert_eq!(app.toasts.last().unwrap().level, Level::Error);

        // Rechazo inmediato del host.
        app.apply_loaded(
            View::Songs,
            NavOp::Reset,
            Content::Tracks(vec![remote(21, "echo:z"), tracks()[1].clone()]),
        );
        let tag = tag_of(&app.update(key(KeyCode::Enter), now));
        assert_eq!(app.plugin_call_failed(tag, "no está".into()), [play(1)]);
    }

    #[test]
    fn estados_y_notificaciones() {
        let mut app = app_with_sources();
        let now = Instant::now();
        let status = |s| {
            plugin(HostEvent::Status {
                plugin: "echo".into(),
                status: s,
            })
        };
        app.update(
            status(PluginStatus::Restarting {
                attempt: 1,
                reason: "salió con código 1".into(),
            }),
            now,
        );
        assert_eq!(app.toasts.last().unwrap().level, Level::Warn);
        assert!(matches!(app.sources[0].status, PluginStatus::Restarting { .. }));
        app.update(status(ready()), now);
        assert!(app.toasts.last().unwrap().text.contains("vuelve"));

        let progress = |pct| {
            plugin(HostEvent::Progress {
                plugin: "echo".into(),
                progress: Progress {
                    job: 3,
                    pct: Some(pct),
                    msg: Some("descargando".into()),
                },
            })
        };
        app.update(progress(50.0), now);
        let t = app.toasts.last().unwrap().clone();
        assert_eq!(t.progress, Some(0.5));
        app.update(progress(100.0), now);
        let t2 = app.toasts.last().unwrap();
        assert_eq!((t2.id, t2.progress), (t.id, None), "el mismo toast, ya sin barra");

        let add = plugin(HostEvent::LibraryAdd {
            plugin: "echo".into(),
            path: "/d/x.opus".into(),
        });
        assert_eq!(app.update(add, now), [Action::IndexFile("/d/x.opus".into())]);
    }

    #[test]
    fn comandos_de_la_paleta() {
        let mut app = app_with_sources();
        let run = |app: &mut App, text: &str| {
            let mut p = PaletteState::default();
            p.input.set_text(text);
            app.overlay = Some(Overlay::Palette(p));
            app.palette_run()
        };
        assert_eq!(
            run(&mut app, "plugin-restart youtube"),
            [Action::PluginRestart("youtube".into())]
        );
        let acts = run(&mut app, "plugin-search echo dos palabras");
        match acts.as_slice() {
            [
                Action::PluginCall {
                    call: Call::Search(p),
                    ..
                },
            ] => assert_eq!(p.query, "dos palabras"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            run(&mut app, "plugins"),
            [Action::Load {
                view: View::Source("echo".into()),
                op: NavOp::Reset,
            }]
        );
        assert!(
            app.toasts
                .iter()
                .any(|t| t.text.contains("youtube: no disponible"))
        );
        match run(&mut app, "plugin-playlists echo lofi").as_slice() {
            [
                Action::PluginCall {
                    call: Call::Search(p),
                    ..
                },
            ] => assert_eq!((p.query.as_str(), p.kind), ("lofi", SearchKind::Collection)),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            run(&mut app, "downloads"),
            [Action::Load {
                view: View::Downloads,
                op: NavOp::Reset,
            }]
        );
    }

    fn item(uri: &str, kind: ItemKind) -> Item {
        Item {
            uri: uri.into(),
            kind,
            title: uri.to_uppercase(),
            ..Default::default()
        }
    }

    #[test]
    fn urls_y_playlists_de_una_fuente() {
        let mut app = app_with_sources();
        let now = Instant::now();
        app.apply_loaded(View::Source("echo".into()), NavOp::Reset, Content::default());

        // Una URL en la búsqueda se abre directamente.
        let acts = app.plugin_search("echo", "https://youtu.be/abc").unwrap();
        match acts.as_slice() {
            [
                Action::PluginCall {
                    call: Call::Browse(b),
                    ..
                },
            ] => assert_eq!(b.uri, "https://youtu.be/abc"),
            other => panic!("{other:?}"),
        }
        // Lo que devuelve con pistas se guarda y se muestra con el título de la colección.
        let reply = Ok(Reply::Browse(play_plugin_host::proto::BrowseResult {
            title: "Mi lista".into(),
            items: vec![item("echo:1", ItemKind::Track)],
        }));
        match app.update(response(tag_of(&acts), reply), now).as_slice() {
            [Action::StoreRemote { query, items, op, .. }] => {
                assert_eq!((query.as_str(), items.len(), *op), ("Mi lista", 1, NavOp::Push));
            }
            other => panic!("{other:?}"),
        }

        // `playlist:` busca colecciones; se listan y Enter abre una.
        let acts = app.plugin_search("echo", "playlist: lofi").unwrap();
        let reply = Ok(Reply::Search(SearchResult {
            items: vec![
                item("echo:pl1", ItemKind::Collection),
                item("echo:pl2", ItemKind::Collection),
            ],
        }));
        assert!(app.update(response(tag_of(&acts), reply), now).is_empty());
        assert!(matches!(app.view(), View::PluginCollections { query, .. } if query == "lofi"));
        assert_eq!(app.content.len(), 2);
        app.update(ch('j'), now);
        match app.update(key(KeyCode::Enter), now).as_slice() {
            [
                Action::PluginCall {
                    call: Call::Browse(b),
                    ..
                },
            ] => assert_eq!(b.uri, "echo:pl2"),
            other => panic!("{other:?}"),
        }
    }

    /// Respuesta a la descarga `tag`.
    fn downloaded(tag: u64, path: &str) -> AppEvent {
        response(
            tag,
            Ok(Reply::Download(play_plugin_host::proto::DownloadResult {
                path: path.into(),
            })),
        )
    }

    fn download_calls(actions: &[Action]) -> Vec<(u64, u64)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::PluginCall {
                    call: Call::Download(d),
                    tag,
                    ..
                } => Some((d.job, *tag)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn descargas_con_concurrencia_progreso_y_enlace() {
        let mut app = app_with_sources();
        let now = Instant::now();
        app.downloads.config = DownloadConfig {
            dir: "/musica/YouTube".into(),
            format: "opus".into(),
            concurrency: 2,
        };
        let mut local = tracks()[0].clone();
        local.id = 99;
        let list = vec![
            remote(10, "echo:a"),
            remote(11, "echo:b"),
            local,
            remote(12, "echo:c"),
        ];
        app.apply_loaded(
            View::Source("echo".into()),
            NavOp::Reset,
            Content::Tracks(list.clone()),
        );
        app.queue.replace(list, 1);

        // `d` descarga la seleccionada…
        let acts = app.update(ch('d'), now);
        match acts.as_slice() {
            [
                Action::PluginCall {
                    plugin,
                    call: Call::Download(d),
                    ..
                },
            ] => {
                assert_eq!(plugin, "echo");
                assert_eq!((d.uri.as_str(), d.format.as_deref()), ("echo:a", Some("opus")));
                assert_eq!(d.dest_dir, std::path::PathBuf::from("/musica/YouTube"));
            }
            other => panic!("{other:?}"),
        }
        let first = download_calls(&acts)[0];
        // …y `D` el resto de remotas (sin repetir la que ya está ni la local): solo arranca
        // una más (concurrencia 2).
        let acts = app.update(ch('D'), now);
        let second = download_calls(&acts);
        assert_eq!(second.len(), 1);
        assert_eq!(app.downloads.active(), 3);
        let summary = app
            .toasts
            .iter()
            .find(|t| t.text.starts_with("Descargando"))
            .unwrap()
            .id;

        // El progreso va al trabajo y al toast resumen, no a un toast propio.
        let toasts = app.toasts.iter().count();
        app.update(
            plugin(HostEvent::Progress {
                plugin: "echo".into(),
                progress: Progress {
                    job: first.0,
                    pct: Some(50.0),
                    msg: Some("descargando".into()),
                },
            }),
            now,
        );
        assert_eq!(app.toasts.iter().count(), toasts);
        assert_eq!(
            app.downloads.get(first.0).unwrap().state,
            JobState::Running {
                pct: Some(50.0),
                msg: Some("descargando".into())
            }
        );
        let p = app
            .toasts
            .iter()
            .find(|t| t.id == summary)
            .unwrap()
            .progress
            .unwrap();
        assert!((p - 0.5 / 3.0).abs() < 1e-3, "{p}");

        // Al terminar: se enlaza la descarga y arranca la siguiente en cola.
        let acts = app.update(downloaded(first.1, "/musica/YouTube/a.opus"), now);
        assert!(acts.contains(&Action::LinkDownload {
            remote: 10,
            path: "/musica/YouTube/a.opus".into()
        }));
        assert_eq!(download_calls(&acts).len(), 1);

        // El Runtime indexa y avisa: la cola pasa a la pista local.
        let mut a_local = tracks()[1].clone();
        a_local.id = 50;
        app.download_linked(10, a_local);
        assert_eq!(
            app.queue.iter().map(|t| t.id).collect::<Vec<_>>(),
            [50, 11, 99, 12]
        );

        // Un error deja el trabajo fallido; una cancelación, cancelado.
        let third = download_calls(&acts)[0];
        let err = Err(CallError::Rpc(play_plugin_host::proto::RpcError::internal("403")));
        app.update(response(second[0].1, err), now);
        assert!(matches!(
            app.downloads.get(second[0].0).unwrap().state,
            JobState::Failed(_)
        ));

        // En la vista de descargas, `x` cancela la que está en marcha.
        app.apply_loaded(View::Downloads, NavOp::Reset, app.downloads_content());
        assert_eq!(app.content.len(), 3);
        app.list.select(0, 3); // la más reciente arriba
        assert_eq!(
            app.update(ch('x'), now),
            [Action::PluginCancel {
                plugin: "echo".into(),
                job: third.0
            }]
        );
        let cancelled = Err(CallError::Rpc(play_plugin_host::proto::RpcError::cancelled()));
        app.update(response(third.1, cancelled), now);
        assert_eq!(app.downloads.get(third.0).unwrap().state, JobState::Cancelled);
        assert_eq!(app.downloads.active(), 0);
        // Se acabó la tanda: el resumen se queda sin barra.
        let t = app.toasts.iter().find(|t| t.id == summary).unwrap();
        assert!(
            t.progress.is_none() && t.text.contains("1 con errores"),
            "{}",
            t.text
        );

        // Enter sobre la fallida la reintenta; `C` quita las terminadas.
        app.list.select(1, 3);
        assert_eq!(download_calls(&app.update(key(KeyCode::Enter), now)).len(), 1);
        app.update(ch('C'), now);
        assert_eq!(app.content.len(), 1);
    }

    #[test]
    fn no_se_descarga_lo_local_ni_con_el_plugin_caido() {
        let mut app = app_with_sources();
        let now = Instant::now();
        assert!(app.update(ch('d'), now).is_empty(), "una pista local");
        let mut yt = remote(30, "yt:x");
        yt.source = "youtube".into();
        app.apply_loaded(View::Songs, NavOp::Reset, Content::Tracks(vec![yt]));
        assert!(app.update(ch('d'), now).is_empty());
        assert!(
            app.toasts
                .iter()
                .any(|t| t.level == Level::Error && t.text.contains("falta yt-dlp"))
        );
        assert_eq!(app.downloads.active(), 0);
    }

    #[test]
    fn caratula_de_una_pista_remota() {
        let mut app = app_with_sources();
        app.cover.picker = Some(ratatui_image::picker::Picker::halfblocks());
        app.queue.replace(vec![remote(10, "echo:a")], 0);
        assert_eq!(app.cover_actions(), [Action::LoadThumbnail(10)]);
        assert!(app.cover_actions().is_empty(), "ya pedida");
    }
}

#[test]
fn keymap_personalizado() {
    let now = Instant::now();
    let mut app = app_with_tracks();
    let (keymap, warnings) = crate::tui::keymap::Keymap::parse(
        "[keys]\nquit = []\nnext = \"ctrl+right\"\n[commands]\n\"ctrl+t\" = \"theme gruvbox\"\nf2 = \"volume\"\nf3 = \"nada\"",
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    app.keymap = keymap;
    assert!(app.update(ch('q'), now).is_empty());
    assert!(!app.quit);
    let ctrl = |code| AppEvent::Term(Event::Key(KeyEvent::new(code, KeyModifiers::CONTROL)));
    // Un comando de la paleta asignado a una tecla.
    assert_eq!(app.update(ctrl(KeyCode::Char('t')), now), [Action::SaveSettings]);
    assert_eq!(app.theme.name, "gruvbox");
    // Sin el argumento que necesita: abre la paleta con el comando escrito.
    app.update(key(KeyCode::F(2)), now);
    assert!(matches!(&app.overlay, Some(Overlay::Palette(p)) if p.input.text() == "volume "));
    app.overlay = None;
    // Un comando que no existe: toast de error.
    app.update(key(KeyCode::F(3)), now);
    assert_eq!(app.toasts.last().unwrap().level, Level::Error);
}

#[test]
fn cambios_en_las_carpetas_recargan_la_vista() {
    let now = Instant::now();
    let mut app = app_with_tracks();
    let stats = play_core::WatchStats {
        added: 2,
        removed: 1,
        ..Default::default()
    };
    let ev = AppEvent::Watch(play_core::WatchEvent::Changed(stats));
    assert_eq!(app.update(ev.clone(), now), [app.reload()]);
    assert_eq!(
        app.toasts.last().unwrap().text,
        "Biblioteca: 2 nuevas · 1 eliminada"
    );
    // En las descargas no se recarga.
    app.apply_loaded(View::Downloads, NavOp::Push, Content::Downloads(vec![]));
    assert!(app.update(ev, now).is_empty());
}

#[test]
fn teclas_multimedia() {
    use crate::tui::media::MediaKey;
    let now = Instant::now();
    let mut app = app_with_tracks();
    let media = |k| AppEvent::Media(k);
    // Parado: play/toggle empiezan la selección.
    assert_eq!(app.update(media(MediaKey::Play), now), [play(0)]);
    started(&mut app, 100);
    assert!(app.update(media(MediaKey::Play), now).is_empty(), "ya suena");
    assert_eq!(app.update(media(MediaKey::Pause), now), [Action::TogglePause]);
    assert_eq!(app.update(media(MediaKey::Toggle), now), [Action::TogglePause]);
    assert_eq!(app.update(media(MediaKey::Next), now), [play(1)]);
    assert_eq!(
        app.update(media(MediaKey::SeekBy(-10_000)), now),
        [Action::SeekRelative(-10_000)]
    );
    assert_eq!(
        app.update(media(MediaKey::SetPosition(Duration::from_secs(30))), now),
        [Action::Seek(Duration::from_secs(30))]
    );
    app.update(AppEvent::Player(PlayerEvent::Paused), now);
    assert!(
        app.update(media(MediaKey::Stop), now).is_empty(),
        "en pausa, Stop no hace nada"
    );
}

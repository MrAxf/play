//! Tests de integración de `play-yt` a través del host.
//!
//! - Sin yt-dlp falla `initialize` con un mensaje claro (siempre se ejecuta).
//! - Los que necesitan red, yt-dlp y ffmpeg van con `#[ignore]`:
//!   `cargo test -p play-yt -- --ignored`.

use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};
use play_plugin_host::proto::{
    BrowseParams, DownloadParams, ItemKind, ResolveParams, SearchKind, SearchParams, error_codes,
};
use play_plugin_host::{Call, CallError, HostEvent, HostOptions, Manifest, PluginHost, PluginStatus, Reply};
use tempfile::TempDir;

/// «Me at the zoo» (19 s): el primer vídeo de YouTube, corto y estable.
const SHORT_VIDEO: &str = "yt:jNQXAC9IVRw";
const WAIT: Duration = Duration::from_secs(120);

struct Fixture {
    host: PluginHost,
    events: Receiver<HostEvent>,
    dir: TempDir,
}

fn start(config: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = dir.path().join("plugins/youtube");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    let command = env!("CARGO_BIN_EXE_play-yt").replace('\\', "/");
    let text = format!(
        "name = 'youtube'\ncommand = '{command}'\ncapabilities = ['search', 'browse', 'resolve', 'download']\n[config]\n{config}\n"
    );
    let manifest = Manifest::parse(&text, plugin_dir).unwrap();
    let opts = HostOptions::new("test", dir.path().join("cache"), dir.path().join("data"));
    let (tx, rx) = unbounded();
    let host = PluginHost::start(vec![manifest], opts, move |ev| {
        let _ = tx.send(ev);
    });
    Fixture {
        host,
        events: rx,
        dir,
    }
}

impl Fixture {
    fn wait<T>(&self, mut pred: impl FnMut(HostEvent) -> Option<T>) -> T {
        let deadline = Instant::now() + WAIT;
        loop {
            let ev = self
                .events
                .recv_deadline(deadline)
                .expect("no llegó el evento esperado");
            if let Some(t) = pred(ev) {
                return t;
            }
        }
    }

    fn status(&self) -> PluginStatus {
        self.wait(|ev| match ev {
            HostEvent::Status { status, .. } if !matches!(status, PluginStatus::Starting) => Some(status),
            _ => None,
        })
    }

    fn call(&self, call: Call, tag: u64) -> Result<Reply, CallError> {
        self.host.call("youtube", call, tag).unwrap();
        self.wait(|ev| match ev {
            HostEvent::Response { tag: t, result, .. } if t == tag => Some(result),
            _ => None,
        })
    }
}

#[test]
fn sin_yt_dlp_falla_al_iniciar() {
    let f = start("yt_dlp = 'no-existe-yt-dlp'");
    match f.status() {
        PluginStatus::Failed(msg) => assert!(msg.contains("falta yt-dlp"), "{msg}"),
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "necesita red, yt-dlp y ffmpeg"]
fn buscar_abrir_y_resolver() {
    let f = start("");
    assert!(f.status().is_ready());

    let search = |query: &str, kind, tag| match f.call(
        Call::Search(SearchParams {
            query: query.into(),
            kind,
            limit: 5,
        }),
        tag,
    ) {
        Ok(Reply::Search(r)) => r.items,
        other => panic!("{other:?}"),
    };
    let videos = search("daft punk one more time", SearchKind::Track, 1);
    assert!(!videos.is_empty());
    assert!(
        videos
            .iter()
            .all(|i| i.kind == ItemKind::Track && i.uri.starts_with("yt:"))
    );

    let lists = search("lofi hip hop", SearchKind::Collection, 2);
    let list = lists.first().expect("alguna playlist");
    assert_eq!(list.kind, ItemKind::Collection);
    match f.call(
        Call::Browse(BrowseParams {
            uri: list.uri.clone(),
        }),
        3,
    ) {
        Ok(Reply::Browse(r)) => assert!(!r.items.is_empty() && !r.title.is_empty()),
        other => panic!("{other:?}"),
    }

    // Una URL en la búsqueda abre el vídeo.
    let by_url = search("https://youtu.be/jNQXAC9IVRw", SearchKind::Track, 4);
    assert_eq!(by_url[0].uri, SHORT_VIDEO);

    let resolve = || {
        f.call(
            Call::Resolve(ResolveParams {
                uri: SHORT_VIDEO.into(),
            }),
            5,
        )
    };
    let r = match resolve() {
        Ok(Reply::Resolve(r)) => r,
        other => panic!("{other:?}"),
    };
    assert!(r.url.starts_with("https://"));
    assert!(r.format.is_some());
    // La segunda vez sale de la caché.
    let t0 = Instant::now();
    assert!(resolve().is_ok());
    assert!(t0.elapsed() < Duration::from_secs(1));
}

#[test]
#[ignore = "necesita red, yt-dlp y ffmpeg"]
fn descargar_con_progreso() {
    let f = start("");
    assert!(f.status().is_ready());
    let dest = f.dir.path().join("musica");
    f.host
        .call(
            "youtube",
            Call::Download(DownloadParams {
                uri: SHORT_VIDEO.into(),
                dest_dir: dest.clone(),
                job: 1,
                format: Some("opus".into()),
            }),
            1,
        )
        .unwrap();
    let mut pcts = Vec::new();
    let res = f.wait(|ev| match ev {
        HostEvent::Progress { progress, .. } => {
            pcts.extend(progress.pct);
            None
        }
        HostEvent::Response { tag: 1, result, .. } => Some(result),
        _ => None,
    });
    let path = match res {
        Ok(Reply::Download(d)) => d.path,
        other => panic!("{other:?}"),
    };
    assert!(path.is_file(), "{}", path.display());
    assert!(path.starts_with(&dest));
    assert_eq!(path.extension().unwrap(), "opus");
    assert_eq!(pcts.last(), Some(&100.0));
    assert!(pcts.windows(2).all(|w| w[0] <= w[1]), "{pcts:?}");
    // La carpeta temporal del trabajo se borra.
    assert!(!f.dir.path().join("cache/youtube/job-1").exists());
}

#[test]
#[ignore = "necesita red, yt-dlp y ffmpeg"]
fn cancelar_una_descarga() {
    let f = start("");
    assert!(f.status().is_ready());
    f.host
        .call(
            "youtube",
            Call::Download(DownloadParams {
                // Un vídeo largo, para que no termine antes de cancelar.
                uri: "yt:FGBhQbmPwH8".into(),
                dest_dir: f.dir.path().join("musica"),
                job: 2,
                format: Some("mp3".into()),
            }),
            1,
        )
        .unwrap();
    f.wait(|ev| matches!(ev, HostEvent::Progress { .. }).then_some(()));
    f.host.cancel("youtube", 2).unwrap();
    let res = f.wait(|ev| match ev {
        HostEvent::Response { tag: 1, result, .. } => Some(result),
        _ => None,
    });
    match res {
        Err(CallError::Rpc(e)) => assert_eq!(e.code, error_codes::CANCELLED),
        other => panic!("{other:?}"),
    }
}

//! Tests de integración del host de plugins con el proceso real de `play-echo`.

use std::path::Path;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};
use play_plugin_host::proto::{Capability, DownloadParams, SearchKind, SearchParams, error_codes};
use play_plugin_host::{Call, CallError, HostEvent, HostOptions, Manifest, PluginHost, PluginStatus, Reply};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(10);

struct Fixture {
    host: PluginHost,
    events: Receiver<HostEvent>,
    dir: TempDir,
}

/// Lanza `play-echo` con la tabla `[config]` dada y ajusta las opciones del host.
fn start(config: &str, tweak: impl FnOnce(&mut HostOptions)) -> Fixture {
    start_with_command(env!("CARGO_BIN_EXE_play-echo"), config, tweak)
}

fn start_with_command(command: &str, config: &str, tweak: impl FnOnce(&mut HostOptions)) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = dir.path().join("plugins/echo");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    let text =
        format!("name = 'echo'\ncommand = '{command}'\ncapabilities = ['search']\n[config]\n{config}\n");
    let manifest = Manifest::parse(&text, plugin_dir).unwrap();
    let mut opts = HostOptions::new("test", dir.path().join("cache"), dir.path().join("data"));
    opts.backoff_min = Duration::from_millis(20);
    tweak(&mut opts);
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
    /// Espera un evento que cumpla `pred` (descartando los demás).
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

    fn status(&self, want: impl Fn(&PluginStatus) -> bool) -> PluginStatus {
        self.wait(|ev| match ev {
            HostEvent::Status { status, .. } if want(&status) => Some(status),
            _ => None,
        })
    }

    fn ready(&self) {
        self.status(PluginStatus::is_ready);
    }

    fn response(&self, tag: u64) -> Result<Reply, CallError> {
        self.wait(|ev| match ev {
            HostEvent::Response { tag: t, result, .. } if t == tag => Some(result),
            _ => None,
        })
    }

    fn search(&self, query: &str, tag: u64) -> Result<Reply, CallError> {
        self.host
            .call(
                "echo",
                Call::Search(SearchParams {
                    query: query.into(),
                    kind: SearchKind::Track,
                    limit: 3,
                }),
                tag,
            )
            .unwrap();
        self.response(tag)
    }
}

fn items(r: Result<Reply, CallError>) -> Vec<String> {
    match r {
        Ok(Reply::Search(s)) => s.items.into_iter().map(|i| i.title).collect(),
        other => panic!("{other:?}"),
    }
}

fn rpc_code(r: Result<Reply, CallError>) -> i64 {
    match r {
        Err(CallError::Rpc(e)) => e.code,
        other => panic!("{other:?}"),
    }
}

#[test]
fn arranca_y_busca() {
    let f = start("", |_| {});
    f.ready();
    let info = f.host.info("echo").unwrap();
    assert!(info.status.is_ready());
    assert_eq!(info.capabilities, Capability::ALL);
    assert_eq!(items(f.search("hola", 1)), ["hola #1", "hola #2", "hola #3"]);
    // Las carpetas propias del plugin se crean.
    assert!(f.dir.path().join("cache/echo").is_dir());
}

#[test]
fn notificaciones_de_progreso() {
    let f = start("", |_| {});
    f.ready();
    f.host
        .call(
            "echo",
            Call::Search(SearchParams {
                query: "progress".into(),
                kind: SearchKind::Track,
                limit: 1,
            }),
            2,
        )
        .unwrap();
    let mut pcts = Vec::new();
    let res = f.wait(|ev| match ev {
        HostEvent::Progress { progress, .. } => {
            pcts.push(progress.pct.unwrap());
            None
        }
        HostEvent::Response { tag: 2, result, .. } => Some(result),
        _ => None,
    });
    assert_eq!(pcts, [0.0, 50.0, 100.0]);
    assert_eq!(items(res).len(), 1);
}

#[test]
fn errores_inmediatos_y_del_plugin() {
    let f = start("capabilities = ['search']", |_| {});
    f.ready();
    assert_eq!(rpc_code(f.search("error", 1)), error_codes::INTERNAL_ERROR);
    let resolve = Call::Resolve(play_plugin_host::proto::ResolveParams { uri: "echo:x".into() });
    assert_eq!(
        f.host.call("echo", resolve.clone(), 2),
        Err(CallError::Unsupported(Capability::Resolve))
    );
    assert!(matches!(
        f.host.call("otro", resolve, 3),
        Err(CallError::UnknownPlugin(_))
    ));
}

#[test]
fn timeout() {
    let f = start("slow_ms = 3000", |o| o.call_timeout = Duration::from_millis(200));
    f.ready();
    let t0 = Instant::now();
    assert_eq!(f.search("slow", 1), Err(CallError::Timeout));
    assert!(t0.elapsed() < Duration::from_secs(2));
    // El plugin sigue atendiendo.
    assert_eq!(items(f.search("otra", 2)).len(), 3);
}

fn download(f: &Fixture, job: u64, tag: u64) {
    let dest = f.dir.path().join("descargas");
    f.host
        .call(
            "echo",
            Call::Download(DownloadParams {
                uri: "echo:x/1".into(),
                dest_dir: dest,
                job,
                format: None,
            }),
            tag,
        )
        .unwrap();
}

#[test]
fn descarga_completa() {
    let f = start("step_ms = 1", |_| {});
    f.ready();
    download(&f, 7, 1);
    let mut added = None;
    let res = f.wait(|ev| match ev {
        HostEvent::LibraryAdd { path, .. } => {
            added = Some(path);
            None
        }
        HostEvent::Response { tag: 1, result, .. } => Some(result),
        _ => None,
    });
    let Ok(Reply::Download(d)) = res else {
        panic!("{res:?}")
    };
    assert!(d.path.is_file());
    assert_eq!(added.as_deref(), Some(d.path.as_path()));
}

#[test]
fn cancelar_descarga() {
    let f = start("step_ms = 100", |_| {});
    f.ready();
    download(&f, 9, 1);
    f.wait(|ev| matches!(ev, HostEvent::Progress { .. }).then_some(()));
    f.host.cancel("echo", 9).unwrap();
    assert_eq!(rpc_code(f.response(1)), error_codes::CANCELLED);
}

#[test]
fn caida_y_reinicio() {
    let f = start("", |_| {});
    f.ready();
    assert!(matches!(f.search("crash", 1), Err(CallError::Crashed(_))));
    let st = f.status(|s| matches!(s, PluginStatus::Restarting { .. }));
    assert!(
        matches!(st, PluginStatus::Restarting { attempt: 1, .. }),
        "{st:?}"
    );
    f.ready();
    assert_eq!(items(f.search("de nuevo", 2)).len(), 3);
}

#[test]
fn demasiadas_caidas_y_reinicio_manual() {
    let f = start("", |o| o.max_crashes = 1);
    f.ready();
    let _ = f.search("crash", 1);
    f.ready();
    let _ = f.search("crash", 2);
    let st = f.status(|s| matches!(s, PluginStatus::Failed(_)));
    assert!(st.describe().contains("demasiado"), "{st:?}");
    assert!(matches!(
        f.host.call(
            "echo",
            Call::Search(SearchParams {
                query: "x".into(),
                kind: SearchKind::Track,
                limit: 1
            }),
            3
        ),
        Err(CallError::Unavailable(_))
    ));
    f.host.restart("echo").unwrap();
    f.ready();
    assert_eq!(items(f.search("vuelve", 4)).len(), 3);
}

#[test]
fn initialize_fallido_no_reintenta() {
    let f = start("fail = 'falta yt-dlp'", |_| {});
    let st = f.status(|s| matches!(s, PluginStatus::Failed(_) | PluginStatus::Restarting { .. }));
    let PluginStatus::Failed(reason) = st else {
        panic!("{st:?}")
    };
    assert!(reason.contains("falta yt-dlp"), "{reason}");
    // No hay bucle de reinicios.
    assert!(
        f.events
            .recv_timeout(Duration::from_millis(300))
            .map_or(true, |ev| !matches!(ev, HostEvent::Status { .. }))
    );
}

#[test]
fn comando_inexistente() {
    let f = start_with_command("no-existe-este-plugin", "", |_| {});
    let st = f.status(|s| matches!(s, PluginStatus::Failed(_)));
    assert!(st.describe().contains("no se pudo lanzar"), "{st:?}");
}

#[test]
fn parada_ordenada() {
    let mut f = start("", |_| {});
    f.ready();
    let t0 = Instant::now();
    f.host.shutdown();
    assert!(t0.elapsed() < Duration::from_secs(3));
    f.status(|s| *s == PluginStatus::Stopped);
}

#[test]
fn los_desactivados_no_arrancan() {
    let dir = Path::new(".");
    let m = Manifest::parse("name = 'x'\ncommand = 'y'\nenabled = false", dir.into()).unwrap();
    let opts = HostOptions::new("test", "c".into(), "d".into());
    let host = PluginHost::start(vec![m], opts, |_| {});
    assert!(host.plugins().is_empty());
}

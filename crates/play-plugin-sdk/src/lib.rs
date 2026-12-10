//! Ayuda para escribir plugins de `play` en Rust: se implementa [`Plugin`] y se llama a
//! [`run`] desde `main`.
//!
//! ```no_run
//! use play_plugin_sdk::{Context, Plugin, proto::*};
//!
//! struct Hola;
//!
//! impl Plugin for Hola {
//!     fn initialize(&self, _: InitializeParams, _: &Context) -> Result<InitializeResult, RpcError> {
//!         Ok(InitializeResult {
//!             name: "hola".into(),
//!             version: "0.1.0".into(),
//!             capabilities: vec![Capability::Search],
//!         })
//!     }
//!
//!     fn search(&self, p: SearchParams, _: &Context) -> Result<SearchResult, RpcError> {
//!         Ok(SearchResult { items: vec![Item { uri: "hola:1".into(), title: p.query, ..Default::default() }] })
//!     }
//! }
//!
//! fn main() -> std::io::Result<()> {
//!     play_plugin_sdk::run(Hola)
//! }
//! ```
//!
//! Cada petición (salvo `initialize`, `cancel` y `shutdown`) se atiende en su propio hilo, así
//! que un `download` largo no bloquea un `search` ni impide recibir su `cancel`. stdout es del
//! protocolo: los mensajes de depuración deben ir a stderr (o con [`Context::log`]).

use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub use play_plugin_proto as proto;
use proto::methods::{BROWSE, CANCEL, DOWNLOAD, INITIALIZE, RESOLVE, SEARCH, SHUTDOWN};
use proto::{
    BrowseParams, BrowseResult, CancelParams, DownloadParams, DownloadResult, InitializeParams,
    InitializeResult, LibraryAdd, Log, LogLevel, Message, Progress, ResolveParams, ResolveResult, RpcError,
    SearchParams, SearchResult, notify,
};

/// Un plugin. Los métodos que no se implementan responden «no soportado».
pub trait Plugin: Send + Sync + 'static {
    /// Comprueba dependencias y devuelve nombre, versión y capacidades.
    fn initialize(&self, params: InitializeParams, ctx: &Context) -> Result<InitializeResult, RpcError>;

    fn search(&self, _params: SearchParams, _ctx: &Context) -> Result<SearchResult, RpcError> {
        Err(RpcError::not_supported(SEARCH))
    }

    fn browse(&self, _params: BrowseParams, _ctx: &Context) -> Result<BrowseResult, RpcError> {
        Err(RpcError::not_supported(BROWSE))
    }

    fn resolve(&self, _params: ResolveParams, _ctx: &Context) -> Result<ResolveResult, RpcError> {
        Err(RpcError::not_supported(RESOLVE))
    }

    /// Debe consultar [`Context::is_cancelled`] con `params.job` y, si se cancela, devolver
    /// [`RpcError::cancelled`].
    fn download(&self, _params: DownloadParams, _ctx: &Context) -> Result<DownloadResult, RpcError> {
        Err(RpcError::not_supported(DOWNLOAD))
    }

    /// Se llama al recibir `shutdown`, antes de responder y salir.
    fn shutdown(&self) {}
}

type Out = Arc<Mutex<Box<dyn Write + Send>>>;

/// Canal hacia el host: notificaciones y estado de cancelación.
#[derive(Clone)]
pub struct Context {
    out: Out,
    cancelled: Arc<Mutex<HashSet<u64>>>,
}

impl Context {
    fn new(out: impl Write + Send + 'static) -> Self {
        Self {
            out: Arc::new(Mutex::new(Box::new(out))),
            cancelled: Arc::default(),
        }
    }

    /// Avance de un trabajo; `pct` entre 0 y 100.
    pub fn progress(&self, job: u64, pct: Option<f32>, msg: Option<&str>) {
        self.notify(
            notify::PROGRESS,
            Progress {
                job,
                pct,
                msg: msg.map(Into::into),
            },
        );
    }

    /// Mensaje para el log del host (los de nivel `warn` o `error` se muestran al usuario).
    pub fn log(&self, level: LogLevel, msg: impl Into<String>) {
        self.notify(
            notify::LOG,
            Log {
                level,
                msg: msg.into(),
            },
        );
    }

    /// Pide al host que indexe un fichero nuevo.
    pub fn library_add(&self, path: &Path) {
        self.notify(notify::LIBRARY_ADD, LibraryAdd { path: path.into() });
    }

    /// El host ha pedido cancelar el trabajo `job`.
    pub fn is_cancelled(&self, job: u64) -> bool {
        self.cancelled.lock().unwrap().contains(&job)
    }

    fn notify(&self, method: &str, params: impl Serialize) {
        self.send(&Message::notification(method, params));
    }

    fn send(&self, msg: &Message) {
        let line = proto::encode(msg);
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        // Si el host ya no lee, no hay a quién avisar.
        let _ = writeln!(out, "{line}").and_then(|_| out.flush());
    }
}

/// Atiende el protocolo por stdin/stdout hasta `shutdown` o hasta que se cierra stdin.
pub fn run<P: Plugin>(plugin: P) -> io::Result<()> {
    run_with(plugin, io::stdin().lock(), io::stdout())
}

/// Como [`run`], con otra entrada y salida (tests).
pub fn run_with<P: Plugin>(
    plugin: P,
    mut input: impl BufRead,
    output: impl Write + Send + 'static,
) -> io::Result<()> {
    let plugin = Arc::new(plugin);
    let ctx = Context::new(output);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if input.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&buf);
        if line.trim().is_empty() {
            continue;
        }
        let (id, method, params) = match proto::decode(&line) {
            Ok(Message::Request { id, method, params }) => (id, method, params),
            Ok(other) => {
                eprintln!("mensaje inesperado del host: {other:?}");
                continue;
            }
            Err(e) => {
                eprintln!("mensaje no válido del host: {e}");
                continue;
            }
        };
        match method.as_str() {
            INITIALIZE => {
                let res = call(params, |p| plugin.initialize(p, &ctx));
                ctx.send(&Message::response(id, res));
            }
            SHUTDOWN => {
                plugin.shutdown();
                ctx.send(&Message::response(id, Ok(Value::Null)));
                return Ok(());
            }
            CANCEL => {
                let res = call(params, |p: CancelParams| {
                    ctx.cancelled.lock().unwrap().insert(p.job);
                    Ok(())
                });
                ctx.send(&Message::response(id, res));
            }
            _ => {
                let plugin = Arc::clone(&plugin);
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let res = dispatch(&*plugin, &method, params, &ctx);
                    ctx.send(&Message::response(id, res));
                });
            }
        }
    }
}

fn dispatch(plugin: &impl Plugin, method: &str, params: Value, ctx: &Context) -> Result<Value, RpcError> {
    match method {
        SEARCH => call(params, |p| plugin.search(p, ctx)),
        BROWSE => call(params, |p| plugin.browse(p, ctx)),
        RESOLVE => call(params, |p| plugin.resolve(p, ctx)),
        DOWNLOAD => {
            let job = params.get("job").and_then(Value::as_u64);
            let res = call(params, |p| plugin.download(p, ctx));
            if let Some(job) = job {
                let was_cancelled = ctx.cancelled.lock().unwrap().remove(&job);
                if was_cancelled && res.is_ok() {
                    return Err(RpcError::cancelled());
                }
            }
            res
        }
        other => Err(RpcError::method_not_found(other)),
    }
}

/// Deserializa los parámetros, llama a `f` y serializa el resultado.
fn call<P: DeserializeOwned, R: Serialize>(
    params: Value,
    f: impl FnOnce(P) -> Result<R, RpcError>,
) -> Result<Value, RpcError> {
    let p = serde_json::from_value(params).map_err(RpcError::invalid_params)?;
    let r = f(p)?;
    serde_json::to_value(r).map_err(|e| RpcError::internal(e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;
    use std::time::Duration;

    use crossbeam_channel::{Receiver, Sender, unbounded};
    use proto::{Capability, Item, error_codes};
    use serde_json::json;

    use super::*;

    struct Prueba;

    impl Plugin for Prueba {
        fn initialize(&self, p: InitializeParams, _: &Context) -> Result<InitializeResult, RpcError> {
            Ok(InitializeResult {
                name: "prueba".into(),
                version: p.host_version,
                capabilities: vec![Capability::Search, Capability::Download],
            })
        }

        fn search(&self, p: SearchParams, ctx: &Context) -> Result<SearchResult, RpcError> {
            ctx.log(LogLevel::Info, "buscando");
            Ok(SearchResult {
                items: vec![Item {
                    uri: "p:1".into(),
                    title: p.query,
                    ..Default::default()
                }],
            })
        }

        fn download(&self, p: DownloadParams, ctx: &Context) -> Result<DownloadResult, RpcError> {
            for _ in 0..500 {
                if ctx.is_cancelled(p.job) {
                    return Err(RpcError::cancelled());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(DownloadResult { path: "x".into() })
        }
    }

    /// Salida que entrega cada línea por un canal.
    struct Lines(Sender<String>, Vec<u8>);

    impl Write for Lines {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.1.extend_from_slice(b);
            while let Some(i) = self.1.iter().position(|&c| c == b'\n') {
                let line: Vec<u8> = self.1.drain(..=i).collect();
                let _ = self.0.send(String::from_utf8(line).unwrap());
            }
            Ok(b.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct Harness {
        input: io::PipeWriter,
        output: Receiver<String>,
        thread: std::thread::JoinHandle<io::Result<()>>,
    }

    impl Harness {
        fn new() -> Self {
            let (r, w) = io::pipe().unwrap();
            let (tx, rx) = unbounded();
            let thread =
                std::thread::spawn(move || run_with(Prueba, BufReader::new(r), Lines(tx, Vec::new())));
            Self {
                input: w,
                output: rx,
                thread,
            }
        }

        fn send(&mut self, id: u64, method: &str, params: Value) {
            writeln!(
                self.input,
                "{}",
                proto::encode(&Message::request(id, method, params))
            )
            .unwrap();
        }

        fn recv(&self) -> Message {
            let line = self
                .output
                .recv_timeout(Duration::from_secs(5))
                .expect("sin respuesta");
            proto::decode(&line).unwrap()
        }

        /// Siguiente respuesta (saltando notificaciones).
        fn response(&self) -> (u64, Result<Value, RpcError>) {
            loop {
                if let Message::Response { id, result } = self.recv() {
                    return (id, result);
                }
            }
        }
    }

    fn init_params() -> Value {
        json!({"protocol_version": 1, "host_version": "9.9", "cache_dir": "c", "data_dir": "d"})
    }

    #[test]
    fn initialize_search_y_shutdown() {
        let mut h = Harness::new();
        h.send(1, INITIALIZE, init_params());
        let (id, r) = h.response();
        assert_eq!(id, 1);
        assert_eq!(r.unwrap()["capabilities"], json!(["search", "download"]));

        h.send(2, SEARCH, json!({"query": "hola"}));
        let log = h.recv();
        assert!(
            matches!(&log, Message::Notification { method, .. } if method == "log"),
            "{log:?}"
        );
        let (id, r) = h.response();
        assert_eq!(id, 2);
        assert_eq!(r.unwrap()["items"][0]["title"], "hola");

        h.send(3, RESOLVE, json!({"uri": "p:1"}));
        assert_eq!(h.response().1.unwrap_err().code, error_codes::NOT_SUPPORTED);
        h.send(4, "inventado", json!({}));
        assert_eq!(h.response().1.unwrap_err().code, error_codes::METHOD_NOT_FOUND);
        h.send(5, SEARCH, json!({"sin_query": true}));
        assert_eq!(h.response().1.unwrap_err().code, error_codes::INVALID_PARAMS);

        h.send(6, SHUTDOWN, Value::Null);
        assert_eq!(h.response(), (6, Ok(Value::Null)));
        h.thread.join().unwrap().unwrap();
    }

    #[test]
    fn cancelar_una_descarga() {
        let mut h = Harness::new();
        h.send(1, DOWNLOAD, json!({"uri": "p:1", "dest_dir": "/tmp", "job": 42}));
        h.send(2, CANCEL, json!({"job": 42}));
        let mut got = [h.response(), h.response()];
        got.sort_by_key(|(id, _)| *id);
        assert_eq!(got[0].1.as_ref().unwrap_err().code, error_codes::CANCELLED);
        assert_eq!(got[1], (2, Ok(Value::Null)));
        drop(h.input);
        h.thread.join().unwrap().unwrap();
    }
}

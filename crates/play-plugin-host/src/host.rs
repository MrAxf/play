//! Procesos de los plugins: arranque, peticiones, timeouts, caídas y reinicios.
//!
//! Por cada plugin hay un hilo supervisor dueño del proceso hijo, un hilo que lee su stdout
//! (respuestas y notificaciones) y otro que pasa su stderr al log. Un único hilo temporizador
//! vence las peticiones que tardan demasiado. Nada de esto bloquea a quien llama: los
//! resultados llegan como [`HostEvent`] por el sumidero que se da en [`PluginHost::start`].

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use play_plugin_proto::methods::{CANCEL, INITIALIZE, SHUTDOWN};
use play_plugin_proto::{
    self as proto, BrowseParams, BrowseResult, CancelParams, Capability, DownloadParams, DownloadResult,
    InitializeParams, InitializeResult, LibraryAdd, Log, Message, Progress, ResolveParams, ResolveResult,
    RpcError, SearchParams, SearchResult, notify,
};
use serde_json::Value;

use crate::manifest::Manifest;

/// Ajustes del host.
#[derive(Debug, Clone)]
pub struct HostOptions {
    /// Versión de la aplicación (se envía en `initialize`).
    pub host_version: String,
    /// Base de las carpetas de caché de los plugins (`<cache_dir>/<nombre>`).
    pub cache_dir: PathBuf,
    /// Base de las carpetas de datos de los plugins (`<data_dir>/<nombre>`).
    pub data_dir: PathBuf,
    pub init_timeout: Duration,
    /// Límite de `search`, `browse` y `resolve` (`download` no tiene).
    pub call_timeout: Duration,
    /// Cuánto se espera a que un plugin salga tras `shutdown` antes de matarlo.
    pub shutdown_timeout: Duration,
    /// Caídas permitidas dentro de `crash_window` antes de darlo por perdido.
    pub max_crashes: usize,
    pub crash_window: Duration,
    /// Espera antes del primer reinicio; se dobla en cada caída seguida hasta `backoff_max`.
    pub backoff_min: Duration,
    pub backoff_max: Duration,
}

impl HostOptions {
    pub fn new(host_version: impl Into<String>, cache_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            host_version: host_version.into(),
            cache_dir,
            data_dir,
            init_timeout: Duration::from_secs(10),
            call_timeout: Duration::from_secs(30),
            shutdown_timeout: Duration::from_secs(1),
            max_crashes: 5,
            crash_window: Duration::from_secs(60),
            backoff_min: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
        }
    }
}

/// Una petición a un plugin.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Search(SearchParams),
    Browse(BrowseParams),
    Resolve(ResolveParams),
    Download(DownloadParams),
}

impl Call {
    pub fn capability(&self) -> Capability {
        match self {
            Call::Search(_) => Capability::Search,
            Call::Browse(_) => Capability::Browse,
            Call::Resolve(_) => Capability::Resolve,
            Call::Download(_) => Capability::Download,
        }
    }

    fn params(&self) -> Value {
        let v = match self {
            Call::Search(p) => serde_json::to_value(p),
            Call::Browse(p) => serde_json::to_value(p),
            Call::Resolve(p) => serde_json::to_value(p),
            Call::Download(p) => serde_json::to_value(p),
        };
        v.unwrap_or(Value::Null)
    }
}

/// Respuesta correcta a una [`Call`].
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Search(SearchResult),
    Browse(BrowseResult),
    Resolve(ResolveResult),
    Download(DownloadResult),
}

fn parse_reply(cap: Capability, v: Value) -> Result<Reply, CallError> {
    let bad = |e: serde_json::Error| CallError::BadReply(e.to_string());
    Ok(match cap {
        Capability::Search => Reply::Search(serde_json::from_value(v).map_err(bad)?),
        Capability::Browse => Reply::Browse(serde_json::from_value(v).map_err(bad)?),
        Capability::Resolve => Reply::Resolve(serde_json::from_value(v).map_err(bad)?),
        Capability::Download => Reply::Download(serde_json::from_value(v).map_err(bad)?),
    })
}

/// Por qué falló una petición.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CallError {
    #[error("{0}")]
    Rpc(RpcError),
    #[error("el plugin no respondió a tiempo")]
    Timeout,
    #[error("el plugin se cayó: {0}")]
    Crashed(String),
    #[error("el plugin no está disponible: {0}")]
    Unavailable(String),
    #[error("el plugin no sabe hacer «{}»", .0.method())]
    Unsupported(Capability),
    #[error("no hay ningún plugin «{0}»")]
    UnknownPlugin(String),
    #[error("respuesta no válida del plugin: {0}")]
    BadReply(String),
}

/// Estado de un plugin.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum PluginStatus {
    /// Lanzado, esperando la respuesta a `initialize`.
    #[default]
    Starting,
    Ready(InitializeResult),
    /// Se cayó; se reiniciará en breve.
    Restarting {
        attempt: u32,
        reason: String,
    },
    /// No se pudo arrancar o se cae demasiado; solo vuelve con [`PluginHost::restart`].
    Failed(String),
    Stopped,
}

impl PluginStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, PluginStatus::Ready(_))
    }

    /// Descripción corta en castellano.
    pub fn describe(&self) -> String {
        match self {
            PluginStatus::Starting => "arrancando".into(),
            PluginStatus::Ready(_) => "listo".into(),
            PluginStatus::Restarting { attempt, reason } => {
                format!("reiniciando (intento {attempt}): {reason}")
            }
            PluginStatus::Failed(reason) => format!("no disponible: {reason}"),
            PluginStatus::Stopped => "parado".into(),
        }
    }
}

/// Lo que el host cuenta a la aplicación.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    Status {
        plugin: String,
        status: PluginStatus,
    },
    /// Resultado de [`PluginHost::call`] con la etiqueta que se dio.
    Response {
        plugin: String,
        tag: u64,
        result: Result<Reply, CallError>,
    },
    Progress {
        plugin: String,
        progress: Progress,
    },
    Log {
        plugin: String,
        log: Log,
    },
    LibraryAdd {
        plugin: String,
        path: PathBuf,
    },
}

/// Resumen de un plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginInfo {
    pub name: String,
    /// Capacidades: las que declaró en `initialize` o, si aún no ha arrancado, las del manifiesto.
    pub capabilities: Vec<Capability>,
    pub status: PluginStatus,
    pub command: PathBuf,
    pub manifest: PathBuf,
}

type Sink = Arc<dyn Fn(HostEvent) + Send + Sync>;

/// Gestiona los procesos de los plugins.
pub struct PluginHost {
    slots: Vec<Arc<Slot>>,
    supervisors: Vec<JoinHandle<()>>,
    timer: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl PluginHost {
    /// Lanza un proceso por manifiesto (los `enabled = false` se ignoran).
    pub fn start(
        manifests: Vec<Manifest>,
        opts: HostOptions,
        sink: impl Fn(HostEvent) + Send + Sync + 'static,
    ) -> Self {
        let sink: Sink = Arc::new(sink);
        let opts = Arc::new(opts);
        let mut slots = Vec::new();
        let mut supervisors = Vec::new();
        for manifest in manifests.into_iter().filter(|m| m.enabled) {
            if slots.iter().any(|s: &Arc<Slot>| s.manifest.name == manifest.name) {
                continue;
            }
            let (ctl_tx, ctl_rx) = unbounded();
            let slot = Arc::new(Slot {
                command: manifest.resolve_command(),
                manifest,
                state: Mutex::new(State::default()),
                ctl: ctl_tx,
                sink: Arc::clone(&sink),
                opts: Arc::clone(&opts),
            });
            let s = Arc::clone(&slot);
            let handle = std::thread::Builder::new()
                .name(format!("plugin-{}", slot.manifest.name))
                .spawn(move || s.supervise(&ctl_rx))
                .expect("no se pudo crear el hilo del plugin");
            slots.push(slot);
            supervisors.push(handle);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let timer = {
            let slots = slots.clone();
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("plugin-timer".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(50));
                        let now = Instant::now();
                        for s in &slots {
                            s.expire(now);
                        }
                    }
                })
                .ok()
        };
        Self {
            slots,
            supervisors,
            timer,
            stop,
        }
    }

    fn slot(&self, name: &str) -> Result<&Arc<Slot>, CallError> {
        self.slots
            .iter()
            .find(|s| s.manifest.name == name)
            .ok_or_else(|| CallError::UnknownPlugin(name.into()))
    }

    /// Envía una petición. El resultado llega como [`HostEvent::Response`] con `tag`; los
    /// errores inmediatos (plugin desconocido, no listo, sin esa capacidad) se devuelven aquí.
    pub fn call(&self, plugin: &str, call: Call, tag: u64) -> Result<(), CallError> {
        let slot = self.slot(plugin)?;
        let cap = call.capability();
        let mut st = slot.state.lock().unwrap();
        match &st.status {
            PluginStatus::Ready(info) if info.capabilities.contains(&cap) => {}
            PluginStatus::Ready(_) => return Err(CallError::Unsupported(cap)),
            other => return Err(CallError::Unavailable(other.describe())),
        }
        let timeout = match cap {
            Capability::Download => None,
            _ => Some(slot.opts.call_timeout),
        };
        slot.send(
            &mut st,
            cap.method(),
            call.params(),
            Kind::Call { tag, cap },
            timeout,
        )
    }

    /// Pide cancelar un trabajo (`download`). La respuesta a la petición original dirá si se
    /// canceló.
    pub fn cancel(&self, plugin: &str, job: u64) -> Result<(), CallError> {
        let slot = self.slot(plugin)?;
        let mut st = slot.state.lock().unwrap();
        let params = serde_json::to_value(CancelParams { job }).unwrap_or(Value::Null);
        let timeout = Some(slot.opts.call_timeout);
        slot.send(&mut st, CANCEL, params, Kind::Internal, timeout)
    }

    /// Reinicia un plugin (también uno que se dio por perdido).
    pub fn restart(&self, plugin: &str) -> Result<(), CallError> {
        let slot = self.slot(plugin)?;
        let _ = slot.ctl.send(Ctl::Restart);
        Ok(())
    }

    pub fn plugins(&self) -> Vec<PluginInfo> {
        self.slots.iter().map(|s| s.info()).collect()
    }

    pub fn info(&self, plugin: &str) -> Option<PluginInfo> {
        self.slot(plugin).ok().map(|s| s.info())
    }

    /// Para todos los plugins (`shutdown` y, si no salen a tiempo, se matan) y espera a sus
    /// hilos.
    pub fn shutdown(&mut self) {
        for s in &self.slots {
            let _ = s.ctl.send(Ctl::Stop);
        }
        for h in self.supervisors.drain(..) {
            let _ = h.join();
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.timer.take() {
            let _ = t.join();
        }
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Órdenes para el supervisor de un plugin.
enum Ctl {
    /// El proceso de la generación dada cerró stdout (salió o se cayó).
    Exited(u64),
    /// Respuesta a `initialize` de la generación dada.
    InitDone(u64, Result<InitializeResult, String>),
    Restart,
    Stop,
}

/// Qué hacer con la respuesta a una petición.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Init,
    /// `cancel`, `shutdown`: la respuesta no interesa.
    Internal,
    Call {
        tag: u64,
        cap: Capability,
    },
}

struct Pending {
    kind: Kind,
    deadline: Option<Instant>,
}

#[derive(Default)]
struct State {
    status: PluginStatus,
    /// stdin del proceso actual.
    stdin: Option<ChildStdin>,
    /// Generación del proceso actual (cambia en cada arranque).
    generation: u64,
    pending: HashMap<u64, Pending>,
    next_id: u64,
}

struct Slot {
    manifest: Manifest,
    command: PathBuf,
    state: Mutex<State>,
    ctl: Sender<Ctl>,
    sink: Sink,
    opts: Arc<HostOptions>,
}

/// Cómo terminó un proceso.
enum End {
    Crashed(String),
    /// La inicialización falló: no tiene sentido reintentar solo.
    Fatal(String),
    Restart,
    Stop,
}

impl Slot {
    fn name(&self) -> &str {
        &self.manifest.name
    }

    fn info(&self) -> PluginInfo {
        let st = self.state.lock().unwrap();
        let status = st.status.clone();
        let capabilities = match &status {
            PluginStatus::Ready(i) => i.capabilities.clone(),
            _ => self.manifest.capabilities.clone(),
        };
        PluginInfo {
            name: self.manifest.name.clone(),
            capabilities,
            status,
            command: self.command.clone(),
            manifest: self.manifest.file(),
        }
    }

    fn emit(&self, ev: HostEvent) {
        (self.sink)(ev);
    }

    fn set_status(&self, status: PluginStatus) {
        self.state.lock().unwrap().status = status.clone();
        tracing::info!(plugin = self.name(), estado = %status.describe(), "estado del plugin");
        self.emit(HostEvent::Status {
            plugin: self.name().into(),
            status,
        });
    }

    /// Escribe una petición en stdin y la apunta como pendiente.
    fn send(
        &self,
        st: &mut State,
        method: &str,
        params: Value,
        kind: Kind,
        timeout: Option<Duration>,
    ) -> Result<(), CallError> {
        let Some(stdin) = st.stdin.as_mut() else {
            return Err(CallError::Unavailable("el proceso no está en marcha".into()));
        };
        st.next_id += 1;
        let id = st.next_id;
        let line = proto::encode(&Message::Request {
            id,
            method: method.into(),
            params,
        });
        if let Err(e) = writeln!(stdin, "{line}").and_then(|_| stdin.flush()) {
            return Err(CallError::Crashed(format!("no se pudo escribir: {e}")));
        }
        st.pending.insert(
            id,
            Pending {
                kind,
                deadline: timeout.map(|t| Instant::now() + t),
            },
        );
        Ok(())
    }

    /// Vence las peticiones cuyo plazo ha pasado.
    fn expire(&self, now: Instant) {
        let expired: Vec<(Kind, u64)> = {
            let mut st = self.state.lock().unwrap();
            let ids: Vec<u64> = st
                .pending
                .iter()
                .filter(|(_, p)| p.deadline.is_some_and(|d| d <= now))
                .map(|(id, _)| *id)
                .collect();
            let generation = st.generation;
            ids.into_iter()
                .filter_map(|id| st.pending.remove(&id))
                .map(|p| (p.kind, generation))
                .collect()
        };
        for (kind, generation) in expired {
            self.finish(kind, generation, Err(CallError::Timeout));
        }
    }

    /// Entrega el resultado de una petición.
    fn finish(&self, kind: Kind, generation: u64, result: Result<Value, CallError>) {
        match kind {
            Kind::Init => {
                let res = result.map_err(|e| e.to_string()).and_then(|v| {
                    serde_json::from_value::<InitializeResult>(v)
                        .map_err(|e| format!("respuesta no válida a initialize: {e}"))
                });
                let _ = self.ctl.send(Ctl::InitDone(generation, res));
            }
            Kind::Internal => {}
            Kind::Call { tag, cap } => {
                let result = result.and_then(|v| parse_reply(cap, v));
                self.emit(HostEvent::Response {
                    plugin: self.name().into(),
                    tag,
                    result,
                });
            }
        }
    }

    /// Falla todas las peticiones pendientes.
    fn fail_pending(&self, reason: &str) {
        let (pending, generation) = {
            let mut st = self.state.lock().unwrap();
            st.stdin = None;
            (std::mem::take(&mut st.pending), st.generation)
        };
        for (_, p) in pending {
            if !matches!(p.kind, Kind::Init) {
                self.finish(p.kind, generation, Err(CallError::Crashed(reason.into())));
            }
        }
    }

    /// Bucle del supervisor: arranca el proceso, lo vigila y lo reinicia.
    fn supervise(self: Arc<Self>, ctl: &Receiver<Ctl>) {
        let mut crashes: VecDeque<Instant> = VecDeque::new();
        let mut attempt = 0u32;
        loop {
            let end = match self.spawn() {
                Ok((child, generation)) => self.watch(child, generation, ctl),
                Err(e) => End::Fatal(e),
            };
            let wait_for_restart = match end {
                End::Stop => {
                    self.set_status(PluginStatus::Stopped);
                    return;
                }
                End::Restart => {
                    crashes.clear();
                    attempt = 0;
                    continue;
                }
                End::Fatal(reason) => {
                    self.set_status(PluginStatus::Failed(reason));
                    None
                }
                End::Crashed(reason) => {
                    let now = Instant::now();
                    crashes.push_back(now);
                    while crashes
                        .front()
                        .is_some_and(|t| now.duration_since(*t) > self.opts.crash_window)
                    {
                        crashes.pop_front();
                    }
                    if crashes.len() > self.opts.max_crashes {
                        self.set_status(PluginStatus::Failed(format!("se cae demasiado ({reason})")));
                        None
                    } else {
                        attempt += 1;
                        let backoff = self
                            .opts
                            .backoff_min
                            .saturating_mul(1 << (attempt - 1).min(16))
                            .min(self.opts.backoff_max);
                        self.set_status(PluginStatus::Restarting { attempt, reason });
                        Some(backoff)
                    }
                }
            };
            // Espera (con límite tras una caída; sin él si se dio por perdido) a que toque
            // reiniciar o a que se pida parar.
            let deadline = wait_for_restart.map(|d| Instant::now() + d);
            loop {
                let msg = match deadline {
                    Some(d) => match ctl.recv_deadline(d) {
                        Ok(m) => Some(m),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    },
                    None => match ctl.recv() {
                        Ok(m) => Some(m),
                        Err(_) => return,
                    },
                };
                match msg {
                    None => break,
                    Some(Ctl::Stop) => {
                        self.set_status(PluginStatus::Stopped);
                        return;
                    }
                    Some(Ctl::Restart) => {
                        crashes.clear();
                        attempt = 0;
                        break;
                    }
                    // Restos de un proceso anterior.
                    Some(Ctl::Exited(_) | Ctl::InitDone(..)) => {}
                }
            }
        }
    }

    /// Lanza el proceso, sus hilos de lectura y la petición `initialize`.
    fn spawn(self: &Arc<Self>) -> Result<(Child, u64), String> {
        let mut cmd = Command::new(&self.command);
        cmd.args(&self.manifest.args)
            .current_dir(&self.manifest.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("no se pudo lanzar {}: {e}", self.command.display()))?;
        let stdout = child.stdout.take().expect("stdout en pipe");
        let stderr = child.stderr.take().expect("stderr en pipe");
        let generation = {
            let mut st = self.state.lock().unwrap();
            st.generation += 1;
            st.stdin = child.stdin.take();
            st.pending.clear();
            st.generation
        };
        self.set_status(PluginStatus::Starting);

        let me = Arc::clone(self);
        let reader = std::thread::Builder::new()
            .name(format!("plugin-{}-out", self.name()))
            .spawn(move || me.read_stdout(stdout, generation));
        let name = self.name().to_string();
        let errs = std::thread::Builder::new()
            .name(format!("plugin-{}-err", self.name()))
            .spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    match line {
                        Ok(l) => tracing::info!(plugin = %name, "{l}"),
                        Err(_) => break,
                    }
                }
            });
        if reader.is_err() || errs.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("no se pudieron crear los hilos del plugin".into());
        }

        let name = self.name().to_string();
        let params = InitializeParams {
            protocol_version: proto::PROTOCOL_VERSION,
            host_version: self.opts.host_version.clone(),
            config: self.manifest.config.clone(),
            cache_dir: self.opts.cache_dir.join(&name),
            data_dir: self.opts.data_dir.join(&name),
        };
        for d in [&params.cache_dir, &params.data_dir] {
            let _ = std::fs::create_dir_all(d);
        }
        let params = serde_json::to_value(params).unwrap_or(Value::Null);
        let sent = {
            let mut st = self.state.lock().unwrap();
            self.send(
                &mut st,
                INITIALIZE,
                params,
                Kind::Init,
                Some(self.opts.init_timeout),
            )
        };
        if let Err(e) = sent {
            // Seguramente ya ha salido; el lector avisará con `Exited`.
            tracing::warn!(plugin = self.name(), error = %e, "no se pudo enviar initialize");
        }
        Ok((child, generation))
    }

    /// Espera a que el proceso termine o a una orden.
    fn watch(&self, mut child: Child, generation: u64, ctl: &Receiver<Ctl>) -> End {
        let mut fatal = None;
        let end = loop {
            let Ok(msg) = ctl.recv() else {
                break End::Stop;
            };
            match msg {
                Ctl::InitDone(g, res) if g == generation => match res {
                    Ok(info) => {
                        tracing::info!(plugin = self.name(), version = %info.version, "plugin listo");
                        self.set_status(PluginStatus::Ready(info));
                    }
                    Err(e) => {
                        fatal = Some(e);
                        // Se mata y se espera al `Exited` del lector.
                        let _ = child.kill();
                    }
                },
                Ctl::Exited(g) if g == generation => {
                    let status = wait_briefly(&mut child);
                    break match fatal.take() {
                        Some(e) => End::Fatal(e),
                        None => End::Crashed(status),
                    };
                }
                Ctl::Restart => {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.fail_pending("reiniciado");
                    return End::Restart;
                }
                Ctl::Stop => {
                    self.stop_child(&mut child, generation, ctl);
                    self.fail_pending("parado");
                    return End::Stop;
                }
                _ => {}
            }
        };
        if let End::Crashed(reason) | End::Fatal(reason) = &end {
            tracing::warn!(plugin = self.name(), motivo = %reason, "el plugin terminó");
            self.fail_pending(reason);
        }
        end
    }

    /// Parada ordenada: `shutdown`, cerrar stdin y esperar; si no sale a tiempo, se mata.
    fn stop_child(&self, child: &mut Child, generation: u64, ctl: &Receiver<Ctl>) {
        {
            let mut st = self.state.lock().unwrap();
            let _ = self.send(&mut st, SHUTDOWN, Value::Null, Kind::Internal, None);
            st.stdin = None;
        }
        let deadline = Instant::now() + self.opts.shutdown_timeout;
        loop {
            match ctl.recv_deadline(deadline) {
                Ok(Ctl::Exited(g)) if g == generation => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
        }
        let _ = child.wait();
    }

    /// Lee las líneas de stdout hasta que se cierra.
    fn read_stdout(&self, stdout: std::process::ChildStdout, generation: u64) {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let line = String::from_utf8_lossy(&buf);
            if line.trim().is_empty() {
                continue;
            }
            match proto::decode(&line) {
                Ok(Message::Response { id, result }) => {
                    let pending = {
                        let mut st = self.state.lock().unwrap();
                        if st.generation == generation {
                            st.pending.remove(&id)
                        } else {
                            None
                        }
                    };
                    if let Some(p) = pending {
                        self.finish(p.kind, generation, result.map_err(CallError::Rpc));
                    }
                }
                Ok(Message::Notification { method, params }) => self.notification(&method, params),
                Ok(Message::Request { method, .. }) => {
                    tracing::warn!(plugin = self.name(), %method, "el plugin envió una petición; se ignora");
                }
                Err(e) => {
                    let shown: String = line.chars().take(200).collect();
                    tracing::warn!(plugin = self.name(), error = %e, linea = %shown.trim_end(), "salida no válida");
                }
            }
        }
        let _ = self.ctl.send(Ctl::Exited(generation));
    }

    fn notification(&self, method: &str, params: Value) {
        let plugin = self.name().to_string();
        let ev = match method {
            notify::PROGRESS => serde_json::from_value::<Progress>(params)
                .map(|progress| HostEvent::Progress { plugin, progress }),
            notify::LOG => serde_json::from_value::<Log>(params).map(|log| HostEvent::Log { plugin, log }),
            notify::LIBRARY_ADD => serde_json::from_value::<LibraryAdd>(params)
                .map(|a| HostEvent::LibraryAdd { plugin, path: a.path }),
            other => {
                tracing::warn!(plugin = self.name(), metodo = other, "notificación desconocida");
                return;
            }
        };
        match ev {
            Ok(ev) => self.emit(ev),
            Err(e) => {
                tracing::warn!(plugin = self.name(), metodo = method, error = %e, "notificación no válida")
            }
        }
    }
}

/// Espera un momento a que el proceso termine (ya cerró stdout) y describe cómo salió.
fn wait_briefly(child: &mut Child) -> String {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return match status.code() {
                    Some(c) => format!("salió con código {c}"),
                    None => "terminó por una señal".into(),
                };
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return "cerró su salida".into();
            }
        }
    }
}

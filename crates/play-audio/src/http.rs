//! Streaming HTTP con descarga progresiva.
//!
//! [`HttpStream::open`] lanza un hilo que descarga el audio a un fichero temporal en trozos con
//! `Range` (YouTube estrangula las peticiones sin rango). Los lectores ([`HttpReader`]) leen y
//! saltan sobre ese fichero; si piden bytes que aún no han llegado, esperan. Así el seek hacia
//! atrás es gratis y se puede reabrir la fuente desde el principio (el seek lineal de respaldo
//! de Matroska lo necesita), cosa que con un stream HTTP directo no se podría.
//!
//! Cuando se suelta el último lector (y el [`HttpStream`]), la descarga se cancela y el
//! temporal se borra.
//!
//! Los servidores de vídeo de Google rechazan la cabecera `Range` (403) y piden el rango como
//! parámetro de la URL (`&range=0-4194303`, como hace yt-dlp); en ese modo la longitud total
//! sale del parámetro `clen`. Se usa de entrada con `googlevideo.com` y, con cualquier otro
//! servidor, si la primera petición con `Range` recibe un 403.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use symphonia::core::io::MediaSource;
use ureq::Agent;

use crate::locator::RemoteMedia;

/// Tamaño de cada petición con `Range`.
const CHUNK: u64 = 4 * 1024 * 1024;
/// Intentos por trozo antes de dar la descarga por fallida.
const RETRIES: u32 = 3;
/// Cuánto espera un lector a que lleguen datos antes de rendirse.
const READ_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
struct State {
    /// Bytes ya escritos en el temporal (siempre desde el 0, sin huecos).
    downloaded: u64,
    /// Longitud total, si el servidor la dice.
    total: Option<u64>,
    done: bool,
    error: Option<String>,
    cancelled: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    cond: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.lock());
        self.cond.notify_all();
    }
}

/// Lo que comparten el [`HttpStream`] y sus lectores; al soltarse se cancela la descarga.
struct Inner {
    shared: Arc<Shared>,
    path: PathBuf,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shared.update(|s| s.cancelled = true);
    }
}

/// Una descarga en curso (o terminada) de un audio remoto.
#[derive(Clone)]
pub struct HttpStream {
    inner: Arc<Inner>,
}

impl HttpStream {
    /// Empieza a descargar `media` en segundo plano.
    pub fn open(media: &RemoteMedia) -> io::Result<Self> {
        let tmp = tempfile::Builder::new()
            .prefix("play-stream-")
            .suffix(".part")
            .tempfile()?;
        let path = tmp.path().to_path_buf();
        let shared = Arc::new(Shared::default());
        let worker = Downloader {
            agent: agent(),
            query_range: Cell::new(wants_query_range(&media.url)),
            media: media.clone(),
            shared: shared.clone(),
        };
        thread::Builder::new()
            .name("play-http".into())
            .spawn(move || worker.run(tmp))?;
        Ok(Self {
            inner: Arc::new(Inner { shared, path }),
        })
    }

    /// Un lector nuevo desde el byte 0.
    pub fn reader(&self) -> io::Result<HttpReader> {
        Ok(HttpReader {
            file: File::open(&self.inner.path)?,
            pos: 0,
            inner: self.inner.clone(),
        })
    }

    /// Espera a tener `bytes` descargados (o el fichero entero si es más pequeño).
    pub fn wait_for(&self, bytes: u64, timeout: Duration) -> io::Result<()> {
        let shared = &self.inner.shared;
        let mut st = shared.lock();
        loop {
            if let Some(e) = &st.error {
                return Err(io::Error::other(e.clone()));
            }
            if st.done || st.downloaded >= bytes {
                return Ok(());
            }
            let (guard, res) = shared
                .cond
                .wait_timeout(st, timeout)
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
            if res.timed_out() && !st.done && st.downloaded < bytes && st.error.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "el servidor no envía datos",
                ));
            }
        }
    }

    /// (descargado, total) en bytes.
    pub fn progress(&self) -> (u64, Option<u64>) {
        let st = self.inner.shared.lock();
        (st.downloaded, st.total)
    }
}

/// Lector con `Read + Seek` sobre una [`HttpStream`]; espera a los datos que aún no han llegado.
pub struct HttpReader {
    // `file` antes que `inner`: en Windows el temporal solo se puede borrar sin handles abiertos.
    file: File,
    pos: u64,
    inner: Arc<Inner>,
}

impl HttpReader {
    /// Espera a que haya datos en `pos` (o se sepa que no los habrá). Devuelve los disponibles
    /// a partir de `pos` (0 = fin).
    fn wait_available(&self) -> io::Result<u64> {
        let shared = &self.inner.shared;
        let mut st = shared.lock();
        loop {
            if st.downloaded > self.pos {
                return Ok(st.downloaded - self.pos);
            }
            if let Some(e) = &st.error {
                return Err(io::Error::other(e.clone()));
            }
            if st.done {
                return Ok(0);
            }
            let (guard, res) = shared
                .cond
                .wait_timeout(st, READ_WAIT)
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
            if res.timed_out() && st.downloaded <= self.pos && !st.done && st.error.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "el servidor no envía datos",
                ));
            }
        }
    }

    /// Longitud total; si no se conoce, espera al final de la descarga.
    fn total(&self) -> io::Result<u64> {
        let shared = &self.inner.shared;
        let mut st = shared.lock();
        loop {
            if let Some(t) = st.total {
                return Ok(t);
            }
            if st.done {
                return Ok(st.downloaded);
            }
            if let Some(e) = &st.error {
                return Err(io::Error::other(e.clone()));
            }
            st = shared.cond.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Read for HttpReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let avail = self.wait_available()?;
        if avail == 0 {
            return Ok(0);
        }
        let n = usize::try_from(avail).unwrap_or(usize::MAX).min(buf.len());
        self.file.seek(SeekFrom::Start(self.pos))?;
        let n = self.file.read(&mut buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HttpReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let new = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => self.total()?.checked_add_signed(d),
        };
        self.pos =
            new.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek a una posición negativa"))?;
        Ok(self.pos)
    }
}

impl MediaSource for HttpReader {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.inner.shared.lock().total
    }
}

fn agent() -> Agent {
    Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .build()
        .into()
}

struct Downloader {
    agent: Agent,
    media: RemoteMedia,
    shared: Arc<Shared>,
    /// Pedir el rango como parámetro `range=` de la URL en vez de con la cabecera `Range`.
    query_range: Cell<bool>,
}

/// ¿Servidor que solo acepta el rango en la URL?
fn wants_query_range(url: &str) -> bool {
    let host = crate::locator::RemoteMedia::new(url).host().to_ascii_lowercase();
    host == "googlevideo.com" || host.ends_with(".googlevideo.com")
}

/// Valor del parámetro `name` de la URL.
fn query_param<'a>(url: &'a str, name: &str) -> Option<&'a str> {
    let query = url.split_once('?')?.1;
    let query = query.split('#').next().unwrap_or(query);
    query
        .split('&')
        .find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v))
}

/// Cómo acabó una petición.
enum ChunkEnd {
    /// Hay más trozos que pedir.
    More,
    /// El fichero está completo.
    Done,
}

impl Downloader {
    fn run(self, tmp: tempfile::NamedTempFile) {
        let mut file = tmp.as_file();
        let mut failures = 0;
        loop {
            if self.shared.lock().cancelled {
                tracing::debug!("descarga HTTP cancelada");
                break;
            }
            match self.chunk(&mut file) {
                Ok(ChunkEnd::More) => failures = 0,
                Ok(ChunkEnd::Done) => {
                    self.shared.update(|s| s.done = true);
                    tracing::debug!(bytes = self.shared.lock().downloaded, "descarga HTTP completa");
                    break;
                }
                Err(e) => {
                    failures += 1;
                    if failures >= RETRIES || self.shared.lock().cancelled {
                        tracing::warn!(host = self.media.host(), error = %e, "descarga HTTP fallida");
                        self.shared.update(|s| s.error = Some(e.to_string()));
                        break;
                    }
                    tracing::debug!(error = %e, failures, "reintentando trozo");
                    thread::sleep(Duration::from_millis(300 * u64::from(failures)));
                }
            }
        }
        // Esperar a que se suelten los lectores antes de borrar el temporal (en Windows no se
        // puede borrar un fichero abierto).
        let mut st = self.shared.lock();
        while !st.cancelled {
            st = self.shared.cond.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        drop(st);
        drop(tmp);
    }

    fn chunk(&self, file: &mut &File) -> io::Result<ChunkEnd> {
        let (start, total) = {
            let st = self.shared.lock();
            (st.downloaded, st.total)
        };
        if total.is_some_and(|t| start >= t) {
            return Ok(ChunkEnd::Done);
        }
        let end = start + CHUNK - 1;
        let end = total.map_or(end, |t| end.min(t - 1));
        let query = self.query_range.get();

        let url = if query {
            let sep = if self.media.url.contains('?') { '&' } else { '?' };
            format!("{}{sep}range={start}-{end}", self.media.url)
        } else {
            self.media.url.clone()
        };
        let mut req = self.agent.get(&url);
        for (k, v) in &self.media.headers {
            req = req.header(k, v);
        }
        if !query {
            req = req.header("Range", format!("bytes={start}-{end}"));
        }
        let mut resp = req.call().map_err(io::Error::other)?;

        let status = resp.status().as_u16();
        if status == 403 && !query && start == 0 {
            tracing::debug!(
                host = self.media.host(),
                "403 con Range: se prueba el rango en la URL"
            );
            self.query_range.set(true);
            return Ok(ChunkEnd::More);
        }
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let (skip, ranged) = match status {
            // Rango en la URL: el cuerpo es el trozo pedido; la longitud total va en `clen`.
            200 if query => {
                if total.is_none()
                    && let Some(len) = query_param(&self.media.url, "clen").and_then(|v| v.parse().ok())
                {
                    self.shared.update(|s| s.total = Some(len));
                }
                (0, true)
            }
            206 => {
                let (first, len) = header("content-range")
                    .as_deref()
                    .and_then(parse_content_range)
                    .ok_or_else(|| io::Error::other("Content-Range inválido"))?;
                if first != start {
                    return Err(io::Error::other("el servidor devolvió otro rango"));
                }
                if let Some(len) = len {
                    self.shared.update(|s| s.total = Some(len));
                }
                (0, true)
            }
            // El servidor ignora `Range`: viene el fichero entero; saltamos lo que ya tenemos.
            200 => {
                let len = header("content-length").and_then(|v| v.parse().ok());
                self.shared.update(|s| s.total = len);
                (start, false)
            }
            416 if total.is_none() && start > 0 => return Ok(ChunkEnd::Done),
            _ => return Err(io::Error::other(format!("HTTP {status}"))),
        };

        let mut body = resp.body_mut().as_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let mut to_skip = skip;
        let mut received = 0u64;
        loop {
            if self.shared.lock().cancelled {
                return Ok(ChunkEnd::Done);
            }
            let n = match body.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let mut data = &buf[..n];
            if to_skip > 0 {
                let s = usize::try_from(to_skip).unwrap_or(usize::MAX).min(data.len());
                data = &data[s..];
                to_skip -= s as u64;
            }
            if data.is_empty() {
                continue;
            }
            file.seek(SeekFrom::Start(start + received))?;
            file.write_all(data)?;
            received += data.len() as u64;
            self.shared.update(|s| s.downloaded = start + received);
        }

        let st = self.shared.lock();
        match st.total {
            Some(t) if st.downloaded >= t => Ok(ChunkEnd::Done),
            // Sin rango el cuerpo era todo el fichero.
            _ if !ranged => Ok(ChunkEnd::Done),
            // Sin longitud total: un trozo incompleto es el final.
            None if received < end - start + 1 => Ok(ChunkEnd::Done),
            _ if received == 0 => Err(io::Error::other("respuesta vacía")),
            _ => Ok(ChunkEnd::More),
        }
    }
}

/// `bytes 0-99/1234` → (0, Some(1234)); `bytes 0-99/*` → (0, None).
fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    let (range, total) = rest.split_once('/')?;
    let (first, _) = range.split_once('-')?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    Some((first.trim().parse().ok()?, total))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Cómo se porta el servidor de pruebas.
    #[derive(Clone, Copy, Default)]
    pub struct ServerOpts {
        /// Ignorar `Range` y mandar siempre el fichero entero.
        pub no_ranges: bool,
        /// Como YouTube: 403 con la cabecera `Range`; el rango va en `?range=a-b`.
        pub query_ranges: bool,
        /// Pausa entre bloques de 16 KiB.
        pub delay: Option<Duration>,
        /// Cortar tras servir estos bytes en total (simula una caída de red).
        pub fail_after: Option<usize>,
    }

    /// Servidor HTTP mínimo que sirve `data` con soporte de `Range`. Devuelve la URL.
    pub fn serve(data: Vec<u8>, opts: ServerOpts) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let data = Arc::new(data);
        let served = Arc::new(AtomicUsize::new(0));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let data = data.clone();
                let served = served.clone();
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut range = None;
                    let mut header_range = false;
                    let mut request = String::new();
                    if reader.read_line(&mut request).unwrap_or(0) == 0 {
                        return;
                    }
                    if opts.query_ranges
                        && let Some(v) = request
                            .split_whitespace()
                            .nth(1)
                            .and_then(|path| query_param(path, "range"))
                    {
                        let (a, b) = v.split_once('-').unwrap();
                        range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().ok()));
                    }
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let line = line.trim_end();
                        if line.is_empty() {
                            break;
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                            header_range = true;
                            let (a, b) = v.split_once('-').unwrap();
                            range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().ok()));
                        }
                    }
                    let len = data.len();
                    if opts.query_ranges && header_range {
                        let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
                        return;
                    }
                    let (head, body) = match range {
                        Some((a, b)) if opts.query_ranges => {
                            let b = b.unwrap_or(len - 1).min(len - 1);
                            (
                                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", b - a + 1),
                                &data[a..=b],
                            )
                        }
                        Some((a, b)) if !opts.no_ranges => {
                            if a >= len {
                                let _ = stream.write_all(
                                    format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\n\r\n").as_bytes(),
                                );
                                return;
                            }
                            let b = b.unwrap_or(len - 1).min(len - 1);
                            (
                                format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{len}\r\nContent-Length: {}\r\n\r\n",
                                    b - a + 1
                                ),
                                &data[a..=b],
                            )
                        }
                        _ => (
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n"),
                            &data[..],
                        ),
                    };
                    if stream.write_all(head.as_bytes()).is_err() {
                        return;
                    }
                    for block in body.chunks(16 * 1024) {
                        if let Some(limit) = opts.fail_after
                            && served.fetch_add(block.len(), Ordering::SeqCst) + block.len() > limit
                        {
                            return; // se corta la conexión a medias
                        }
                        if stream.write_all(block).is_err() {
                            return;
                        }
                        if let Some(d) = opts.delay {
                            thread::sleep(d);
                        }
                    }
                });
            }
        });
        format!("http://{addr}/audio.bin")
    }

    fn datos(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    fn leer_todo(stream: &HttpStream) -> Vec<u8> {
        let mut out = Vec::new();
        stream.reader().unwrap().read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn content_range() {
        assert_eq!(parse_content_range("bytes 0-99/1234"), Some((0, Some(1234))));
        assert_eq!(parse_content_range("bytes 100-199/*"), Some((100, None)));
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn descarga_completa_en_varios_trozos() {
        let data = datos(9 * 1024 * 1024 + 123); // > 2 trozos de 4 MiB
        let s = HttpStream::open(&RemoteMedia::new(serve(data.clone(), Default::default()))).unwrap();
        assert_eq!(leer_todo(&s), data);
        assert_eq!(s.progress(), (data.len() as u64, Some(data.len() as u64)));
    }

    #[test]
    fn rango_en_la_url_como_youtube() {
        let data = datos(9 * 1024 * 1024 + 7);
        let opts = ServerOpts {
            query_ranges: true,
            ..Default::default()
        };
        // Con `clen` se sabe la longitud desde el principio.
        let url = format!("{}?id=1&clen={}", serve(data.clone(), opts), data.len());
        let s = HttpStream::open(&RemoteMedia::new(url)).unwrap();
        assert_eq!(leer_todo(&s), data);
        assert_eq!(s.progress(), (data.len() as u64, Some(data.len() as u64)));
        // Sin `clen`, el trozo incompleto marca el final.
        let s = HttpStream::open(&RemoteMedia::new(serve(data.clone(), opts))).unwrap();
        assert_eq!(leer_todo(&s), data);
    }

    #[test]
    fn parametros_de_la_url() {
        assert!(wants_query_range(
            "https://rr2---sn-x.googlevideo.com/videoplayback?a=1"
        ));
        assert!(!wants_query_range("https://example.com/googlevideo.com"));
        let u = "https://x/v?expire=1&clen=5170000&ei=x#f";
        assert_eq!(query_param(u, "clen"), Some("5170000"));
        assert_eq!(query_param(u, "ei"), Some("x"));
        assert_eq!(query_param(u, "range"), None);
    }

    #[test]
    fn servidor_sin_rangos() {
        let data = datos(300_000);
        let opts = ServerOpts {
            no_ranges: true,
            ..Default::default()
        };
        let s = HttpStream::open(&RemoteMedia::new(serve(data.clone(), opts))).unwrap();
        assert_eq!(leer_todo(&s), data);
    }

    #[test]
    fn seek_y_lectores_independientes() {
        let data = datos(200_000);
        let s = HttpStream::open(&RemoteMedia::new(serve(data.clone(), Default::default()))).unwrap();
        let mut a = s.reader().unwrap();
        let mut buf = [0u8; 10];
        a.seek(SeekFrom::Start(150_000)).unwrap();
        a.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, &data[150_000..150_010]);
        a.seek(SeekFrom::End(-10)).unwrap();
        a.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, &data[data.len() - 10..]);
        assert_eq!(a.byte_len(), Some(data.len() as u64));
        // Un segundo lector empieza desde el principio (es lo que hace la reapertura).
        let mut b = s.reader().unwrap();
        b.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, &data[..10]);
        a.seek(SeekFrom::Current(-20)).unwrap();
        a.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, &data[data.len() - 20..data.len() - 10]);
    }

    #[test]
    fn el_lector_espera_a_los_datos() {
        let data = datos(256 * 1024);
        let opts = ServerOpts {
            delay: Some(Duration::from_millis(5)),
            ..Default::default()
        };
        let s = HttpStream::open(&RemoteMedia::new(serve(data.clone(), opts))).unwrap();
        // Al principio aún no está todo; aun así leer el final funciona (espera).
        let mut r = s.reader().unwrap();
        r.seek(SeekFrom::Start(250_000)).unwrap();
        let mut buf = [0u8; 100];
        r.read_exact(&mut buf).unwrap();
        assert_eq!(&buf[..], &data[250_000..250_100]);
        s.wait_for(u64::MAX, Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn un_corte_de_red_persistente_da_error() {
        let data = datos(500_000);
        let opts = ServerOpts {
            fail_after: Some(200_000),
            ..Default::default()
        };
        // Tras el corte, el servidor sigue cortando (el contador es global): error al final.
        let s = HttpStream::open(&RemoteMedia::new(serve(data, opts))).unwrap();
        let mut out = Vec::new();
        let err = s.reader().unwrap().read_to_end(&mut out).unwrap_err();
        assert!(out.len() <= 200_000, "{}", out.len());
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn error_http() {
        // Un puerto sin servidor: falla la conexión.
        let s = HttpStream::open(&RemoteMedia::new("http://127.0.0.1:9/x")).unwrap();
        assert!(s.wait_for(1, Duration::from_secs(20)).is_err());
    }
}

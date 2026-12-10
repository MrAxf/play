//! `play-echo`: plugin de ejemplo. Devuelve la búsqueda como resultados y sirve para probar el
//! sistema de plugins (y como plantilla para escribir otros).
//!
//! Consultas especiales de `search`: `crash` (el proceso sale con código 1), `slow` (tarda
//! `slow_ms`), `progress` (envía notificaciones de progreso del trabajo 0) y `error`.
//!
//! `[config]`: `file` (lo que devuelve `resolve` y copia `download`), `fail` (initialize falla
//! con ese mensaje, como si faltara una dependencia), `capabilities` (las que declara; por
//! defecto todas), `slow_ms` y `step_ms` (pausa entre los pasos de `download`).

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use play_plugin_sdk::proto::*;
use play_plugin_sdk::{Context, Plugin};
use serde_json::Value;

#[derive(Default)]
struct Settings {
    file: Option<PathBuf>,
    slow: Duration,
    step: Duration,
}

#[derive(Default)]
struct Echo {
    settings: Mutex<Settings>,
}

impl Plugin for Echo {
    fn initialize(&self, p: InitializeParams, ctx: &Context) -> Result<InitializeResult, RpcError> {
        let cfg = &p.config;
        if let Some(msg) = cfg.get("fail").and_then(Value::as_str) {
            return Err(RpcError::missing_dependency(msg));
        }
        let ms = |key: &str, default: u64| {
            Duration::from_millis(cfg.get(key).and_then(Value::as_u64).unwrap_or(default))
        };
        *self.settings.lock().unwrap() = Settings {
            file: cfg.get("file").and_then(Value::as_str).map(PathBuf::from),
            slow: ms("slow_ms", 2000),
            step: ms("step_ms", 50),
        };
        ctx.log(LogLevel::Debug, format!("echo listo (host {})", p.host_version));
        // `capabilities` en [config] limita las que se declaran (para probar el host).
        let capabilities = match cfg.get("capabilities").and_then(Value::as_array) {
            Some(list) => list
                .iter()
                .filter_map(Value::as_str)
                .filter_map(Capability::parse)
                .collect(),
            None => Capability::ALL.to_vec(),
        };
        Ok(InitializeResult {
            name: "echo".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            capabilities,
        })
    }

    fn search(&self, p: SearchParams, ctx: &Context) -> Result<SearchResult, RpcError> {
        match p.query.trim() {
            "crash" => std::process::exit(1),
            "slow" => std::thread::sleep(self.settings.lock().unwrap().slow),
            "error" => return Err(RpcError::internal("error pedido")),
            "progress" => {
                for pct in [0.0, 50.0, 100.0] {
                    ctx.progress(0, Some(pct), Some("buscando"));
                }
            }
            _ => {}
        }
        let n = p.limit.clamp(1, 50);
        let items = (1..=n)
            .map(|i| Item {
                uri: format!("echo:{}/{i}", p.query),
                kind: ItemKind::Track,
                title: format!("{} #{i}", p.query),
                artist: Some("Echo".into()),
                album: Some("Ecos".into()),
                duration_ms: Some(60_000 * u64::from(i)),
                thumbnail: None,
            })
            .collect();
        Ok(SearchResult { items })
    }

    fn browse(&self, p: BrowseParams, ctx: &Context) -> Result<BrowseResult, RpcError> {
        let query = p.uri.strip_prefix("echo:").unwrap_or(&p.uri).to_string();
        let items = self
            .search(
                SearchParams {
                    query: query.clone(),
                    kind: SearchKind::Track,
                    limit: 3,
                },
                ctx,
            )?
            .items;
        Ok(BrowseResult { title: query, items })
    }

    fn resolve(&self, _p: ResolveParams, _ctx: &Context) -> Result<ResolveResult, RpcError> {
        match &self.settings.lock().unwrap().file {
            Some(f) => Ok(ResolveResult {
                url: f.display().to_string(),
                ..Default::default()
            }),
            None => Err(RpcError::new(
                error_codes::NOT_SUPPORTED,
                "echo no tiene audio: pon `file` en [config] de su plugin.toml",
            )),
        }
    }

    fn download(&self, p: DownloadParams, ctx: &Context) -> Result<DownloadResult, RpcError> {
        let (file, step) = {
            let s = self.settings.lock().unwrap();
            (s.file.clone(), s.step)
        };
        for i in 0..=10 {
            if ctx.is_cancelled(p.job) {
                return Err(RpcError::cancelled());
            }
            ctx.progress(p.job, Some(i as f32 * 10.0), Some("descargando"));
            std::thread::sleep(step);
        }
        std::fs::create_dir_all(&p.dest_dir).map_err(|e| RpcError::internal(e.to_string()))?;
        let ext = file
            .as_deref()
            .and_then(|f| f.extension())
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_else(|| "bin".into());
        let dest = p.dest_dir.join(format!("echo-{}.{ext}", p.job));
        let res = match &file {
            Some(f) => std::fs::copy(f, &dest).map(|_| ()),
            None => std::fs::write(&dest, b""),
        };
        res.map_err(|e| RpcError::internal(e.to_string()))?;
        ctx.library_add(&dest);
        Ok(DownloadResult { path: dest })
    }
}

fn main() -> std::io::Result<()> {
    play_plugin_sdk::run(Echo::default())
}

//! Descargas de pistas de plugins: cola de trabajos con concurrencia limitada, progreso, un
//! toast resumen y la vista «Descargas».

use std::path::PathBuf;
use std::time::Instant;

use play_core::{Track, TrackId};
use play_plugin_host::proto::{Capability, DownloadParams, error_codes};
use play_plugin_host::{Call, CallError, Reply};

use super::plugins::Purpose;
use super::{Action, App, NavOp, plural};
use crate::tui::layout::Pane;
use crate::tui::toast::Level;
use crate::tui::view::{Content, View};

/// Dónde, cómo y cuántas a la vez (de `config.toml`).
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadConfig {
    pub dir: PathBuf,
    pub format: String,
    pub concurrency: usize,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("YouTube"),
            format: "opus".into(),
            concurrency: 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Queued,
    Running { pct: Option<f32>, msg: Option<String> },
    Done(PathBuf),
    Failed(String),
    Cancelled,
}

impl JobState {
    pub fn is_active(&self) -> bool {
        matches!(self, JobState::Queued | JobState::Running { .. })
    }
}

/// Un trabajo de descarga.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub job: u64,
    /// Pista remota que se descarga.
    pub track: TrackId,
    pub plugin: String,
    pub uri: String,
    pub title: String,
    pub state: JobState,
}

#[derive(Debug, Default)]
pub struct Downloads {
    pub config: DownloadConfig,
    pub jobs: Vec<Job>,
    next_job: u64,
    /// Toast con el progreso global mientras hay descargas.
    toast: Option<u64>,
    /// Trabajos de la tanda actual (desde que no había ninguna activa) y cuántos han acabado.
    batch_total: usize,
    batch_done: usize,
}

impl Downloads {
    pub fn get(&self, job: u64) -> Option<&Job> {
        self.jobs.iter().find(|j| j.job == job)
    }

    fn get_mut(&mut self, job: u64) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|j| j.job == job)
    }

    /// Descargas en cola o en marcha.
    pub fn active(&self) -> usize {
        self.jobs.iter().filter(|j| j.state.is_active()).count()
    }

    fn running(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| matches!(j.state, JobState::Running { .. }))
            .count()
    }

    /// ¿Es `job` de `plugin` una descarga en marcha?
    pub fn owns(&self, plugin: &str, job: u64) -> bool {
        self.get(job)
            .is_some_and(|j| j.plugin == plugin && j.state.is_active())
    }

    /// Progreso global de la tanda (0–1).
    fn batch_progress(&self) -> f32 {
        if self.batch_total == 0 {
            return 0.0;
        }
        let running: f32 = self
            .jobs
            .iter()
            .filter_map(|j| match &j.state {
                JobState::Running { pct, .. } => Some(pct.unwrap_or(0.0) / 100.0),
                _ => None,
            })
            .sum();
        ((self.batch_done as f32 + running) / self.batch_total as f32).clamp(0.0, 1.0)
    }
}

/// Barra de texto `━━━━──── 45 %` de `width` caracteres.
pub fn gauge(pct: f32, width: usize) -> String {
    let pct = pct.clamp(0.0, 100.0);
    let filled = ((pct / 100.0) * width as f32).round() as usize;
    format!(
        "{}{} {:>3.0} %",
        "━".repeat(filled),
        "─".repeat(width.saturating_sub(filled)),
        pct
    )
}

/// Texto del estado de un trabajo para la vista.
pub fn state_text(state: &JobState) -> String {
    match state {
        JobState::Queued => "en cola".into(),
        JobState::Running { pct, msg } => {
            let bar = gauge(pct.unwrap_or(0.0), 12);
            match msg {
                Some(m) => format!("{bar} {m}"),
                None => bar,
            }
        }
        JobState::Done(_) => "✓ descargada".into(),
        JobState::Failed(e) => format!("✗ {e}"),
        JobState::Cancelled => "cancelada".into(),
    }
}

impl App {
    /// Encola la descarga de las pistas remotas de `tracks` (las locales y las que ya se están
    /// descargando se saltan).
    pub fn download_tracks(&mut self, tracks: Vec<Track>) -> Vec<Action> {
        let mut added = 0;
        let mut errors = Vec::new();
        let before_active = self.downloads.active();
        for t in tracks {
            let (Some(uri), None) = (t.uri.clone(), &t.path) else {
                continue;
            };
            let dup = self
                .downloads
                .jobs
                .iter()
                .any(|j| (j.track == t.id || j.uri == uri) && j.state.is_active());
            if dup {
                continue;
            }
            if let Err(e) = self.usable(&t.source, Capability::Download) {
                if !errors.contains(&e) {
                    errors.push(e);
                }
                continue;
            }
            self.downloads.next_job += 1;
            let job = self.downloads.next_job;
            self.downloads.jobs.push(Job {
                job,
                track: t.id,
                plugin: t.source.clone(),
                uri,
                title: t.display_title(),
                state: JobState::Queued,
            });
            added += 1;
        }
        for e in errors {
            self.error(format!("no se puede descargar: {e}"));
        }
        if added == 0 {
            self.info("Nada que descargar (las pistas ya son locales o se están descargando)");
            return vec![];
        }
        if before_active == 0 {
            self.downloads.batch_total = 0;
            self.downloads.batch_done = 0;
        }
        self.downloads.batch_total += added;
        self.info(format!(
            "{added} {} en la cola de descargas",
            plural(added, "pista", "pistas")
        ));
        let actions = self.pump_downloads();
        self.downloads_changed(Instant::now());
        actions
    }

    /// `d`: descarga la pista seleccionada (de la lista o de la cola).
    pub(super) fn download_selected(&mut self) -> Vec<Action> {
        let track = match self.focus {
            Pane::Queue => self.queue.get(self.queue_list.selected).cloned(),
            Pane::Main => match &self.content {
                Content::Tracks(v) => v.get(self.list.selected).cloned(),
                Content::Downloads(_) => return self.retry_selected_download(),
                _ => None,
            },
            Pane::Sidebar => None,
        };
        match track {
            Some(t) if t.path.is_some() => {
                self.info(format!("«{}» ya está en la biblioteca", t.display_title()));
                vec![]
            }
            Some(t) => self.download_tracks(vec![t]),
            None => vec![],
        }
    }

    /// `D`: descarga todas las pistas remotas de la lista visible.
    pub(super) fn download_view(&mut self) -> Vec<Action> {
        match &self.content {
            Content::Tracks(v) => {
                let remote: Vec<Track> = v.iter().filter(|t| t.path.is_none()).cloned().collect();
                if remote.is_empty() {
                    self.info("No hay pistas remotas en esta lista");
                    return vec![];
                }
                self.download_tracks(remote)
            }
            _ => vec![],
        }
    }

    /// Lanza trabajos en cola hasta llegar a la concurrencia configurada.
    fn pump_downloads(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        let limit = self.downloads.config.concurrency.max(1);
        while self.downloads.running() < limit {
            let Some(j) = self
                .downloads
                .jobs
                .iter_mut()
                .find(|j| j.state == JobState::Queued)
            else {
                break;
            };
            j.state = JobState::Running {
                pct: None,
                msg: Some("empezando".into()),
            };
            let (job, plugin, uri) = (j.job, j.plugin.clone(), j.uri.clone());
            let tag = self.tag(Purpose::Download { job });
            actions.push(Action::PluginCall {
                plugin,
                call: Call::Download(DownloadParams {
                    uri,
                    dest_dir: self.downloads.config.dir.clone(),
                    job,
                    format: Some(self.downloads.config.format.clone()),
                }),
                tag,
            });
        }
        actions
    }

    /// Notificación de progreso de una descarga.
    pub(super) fn download_progress(
        &mut self,
        job: u64,
        pct: Option<f32>,
        msg: Option<String>,
        now: Instant,
    ) {
        if let Some(j) = self.downloads.get_mut(job)
            && j.state.is_active()
        {
            j.state = JobState::Running { pct, msg };
        }
        self.downloads_changed(now);
    }

    /// Terminó (bien, mal o cancelada) la descarga `job`.
    pub(super) fn download_finished(&mut self, job: u64, result: Result<Reply, CallError>) -> Vec<Action> {
        let mut actions = Vec::new();
        let Some(j) = self.downloads.get_mut(job) else {
            return actions;
        };
        let (title, track) = (j.title.clone(), j.track);
        j.state = match result {
            Ok(Reply::Download(d)) => {
                actions.push(Action::LinkDownload {
                    remote: track,
                    path: d.path.clone(),
                });
                JobState::Done(d.path)
            }
            Ok(other) => JobState::Failed(format!("respuesta inesperada: {other:?}")),
            Err(CallError::Rpc(e)) if e.code == error_codes::CANCELLED => JobState::Cancelled,
            Err(e) => JobState::Failed(e.to_string()),
        };
        if let JobState::Failed(e) = &j.state {
            let msg = format!("No se pudo descargar «{title}»: {e}");
            self.error(msg);
        }
        self.downloads.batch_done += 1;
        actions.extend(self.pump_downloads());
        self.downloads_changed(Instant::now());
        actions
    }

    /// El host no aceptó la petición de descarga.
    pub(super) fn download_rejected(&mut self, job: u64, msg: String) -> Vec<Action> {
        self.download_finished(job, Err(CallError::Unavailable(msg)))
    }

    /// La descarga de `remote` ya está en la biblioteca como `local`: la cola pasa a usarla.
    pub fn download_linked(&mut self, remote: TrackId, local: Track) -> Vec<Action> {
        self.queue.replace_track(remote, &local);
        for j in &mut self.downloads.jobs {
            if j.track == remote {
                j.track = local.id;
            }
        }
        self.info(format!("Descargada: {}", local.display_title()));
        vec![self.reload()]
    }

    /// Actualiza el toast resumen y, si está abierta, la vista de descargas.
    fn downloads_changed(&mut self, now: Instant) {
        let active = self.downloads.active();
        let total = self.downloads.batch_total;
        let done = self.downloads.batch_done;
        let alive = self
            .downloads
            .toast
            .filter(|id| self.toasts.iter().any(|t| t.id == *id));
        if active > 0 {
            let text = format!("Descargando {}/{total}", (done + 1).min(total));
            let id = match alive {
                Some(id) => {
                    self.toasts.set_text(id, text);
                    id
                }
                None => self.toasts.push(Level::Info, text, now),
            };
            self.toasts
                .set_progress(id, Some(self.downloads.batch_progress()), now);
            self.downloads.toast = Some(id);
        } else if let Some(id) = alive {
            let failed = self
                .downloads
                .jobs
                .iter()
                .filter(|j| matches!(j.state, JobState::Failed(_)))
                .count();
            let mut text = format!("Descargas terminadas: {done} {}", plural(done, "pista", "pistas"));
            if failed > 0 {
                text += &format!(" ({failed} con errores)");
            }
            self.toasts.set_text(id, text);
            self.toasts.set_progress(id, None, now);
            self.downloads.toast = None;
        }
        if *self.view() == View::Downloads {
            self.refresh_downloads_view();
        }
    }

    /// Contenido de la vista «Descargas» (lo más reciente arriba).
    pub fn downloads_content(&self) -> Content {
        Content::Downloads(self.downloads.jobs.iter().rev().map(|j| j.job).collect())
    }

    fn refresh_downloads_view(&mut self) {
        let content = self.downloads_content();
        if content != self.content {
            self.apply_loaded(View::Downloads, NavOp::Reload, content);
        }
    }

    /// Abre la vista «Descargas».
    pub fn open_downloads(&mut self) -> Vec<Action> {
        self.root = self.downloads_index();
        self.search = None;
        vec![Action::Load {
            view: View::Downloads,
            op: NavOp::Reset,
        }]
    }

    /// Índice de «Descargas» en la barra lateral.
    pub fn downloads_index(&self) -> usize {
        crate::tui::view::ROOTS.len() + self.sources.len()
    }

    fn selected_job(&self) -> Option<Job> {
        match &self.content {
            Content::Downloads(ids) => ids
                .get(self.list.selected)
                .and_then(|id| self.downloads.get(*id))
                .cloned(),
            _ => None,
        }
    }

    /// `x` en «Descargas»: cancela la seleccionada o, si ya acabó, la quita de la lista.
    pub(super) fn cancel_selected_download(&mut self) -> Vec<Action> {
        let Some(j) = self.selected_job() else {
            return vec![];
        };
        match j.state {
            JobState::Running { .. } => {
                self.info(format!("Cancelando «{}»…", j.title));
                vec![Action::PluginCancel {
                    plugin: j.plugin,
                    job: j.job,
                }]
            }
            JobState::Queued => {
                if let Some(x) = self.downloads.get_mut(j.job) {
                    x.state = JobState::Cancelled;
                }
                self.downloads.batch_done += 1;
                self.downloads_changed(Instant::now());
                vec![]
            }
            _ => {
                self.downloads.jobs.retain(|x| x.job != j.job);
                self.downloads_changed(Instant::now());
                vec![]
            }
        }
    }

    /// `C` en «Descargas»: quita las terminadas, fallidas y canceladas.
    pub(super) fn clear_finished_downloads(&mut self) -> Vec<Action> {
        self.downloads.jobs.retain(|j| j.state.is_active());
        self.downloads_changed(Instant::now());
        vec![]
    }

    /// Enter (o `d`) en «Descargas»: reproduce la descargada o reintenta la fallida.
    pub(super) fn activate_download(&mut self) -> Vec<Action> {
        let Some(j) = self.selected_job() else {
            return vec![];
        };
        match j.state {
            JobState::Done(_) => vec![Action::PlayTrack(j.track)],
            JobState::Failed(_) | JobState::Cancelled => self.retry_selected_download(),
            _ => vec![],
        }
    }

    fn retry_selected_download(&mut self) -> Vec<Action> {
        let Some(j) = self.selected_job() else {
            return vec![];
        };
        if !matches!(j.state, JobState::Failed(_) | JobState::Cancelled) {
            return vec![];
        }
        if let Err(e) = self.usable(&j.plugin, Capability::Download) {
            self.error(format!("no se puede descargar: {e}"));
            return vec![];
        }
        if self.downloads.active() == 0 {
            self.downloads.batch_total = 0;
            self.downloads.batch_done = 0;
        }
        self.downloads.batch_total += 1;
        if let Some(x) = self.downloads.get_mut(j.job) {
            x.state = JobState::Queued;
        }
        let actions = self.pump_downloads();
        self.downloads_changed(Instant::now());
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barra_de_progreso() {
        assert_eq!(gauge(50.0, 10), "━━━━━─────  50 %");
        assert_eq!(gauge(150.0, 4), "━━━━ 100 %");
        assert_eq!(gauge(0.0, 4), "────   0 %");
    }
}

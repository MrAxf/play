//! Descubrimiento y arranque de los plugins (compartido por la interfaz y la CLI).

use std::path::{Path, PathBuf};

use play_core::{AppDirs, Config};
use play_plugin_host::{HostEvent, HostOptions, Manifest, PluginHost};

/// Carpetas donde se buscan plugins, por prioridad: `<config>/plugins`, las de `plugin_dirs`
/// y `plugins/` junto al ejecutable (los que vienen en el paquete de instalación).
pub fn plugin_dirs(dirs: &AppDirs, config: &Config) -> Vec<PathBuf> {
    let mut v = vec![dirs.plugins_dir()];
    v.extend(config.plugin_dirs.iter().cloned());
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
    {
        v.push(exe_dir.join("plugins"));
    }
    v
}

/// Plugins que vienen con play (ejecutable y `plugin.toml` incrustado). Los instaladores solo
/// copian ejecutables, así que el manifiesto va dentro de `play`.
const BUNDLED: &[(&str, &str)] = &[("play-yt", include_str!("../../../plugins/play-yt/plugin.toml"))];

/// Todos los manifiestos encontrados (también los desactivados) y los errores.
pub fn discover(dirs: &AppDirs, config: &Config) -> (Vec<Manifest>, Vec<String>) {
    let (mut found, errors) = play_plugin_host::discover(&plugin_dirs(dirs, config));
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
    {
        let extra = bundled(&exe_dir, &found);
        found.extend(extra);
    }
    (found, errors)
}

/// Los plugins incluidos cuyo ejecutable está en `exe_dir` y que no se han encontrado ya
/// (un `plugin.toml` del usuario con el mismo nombre manda).
fn bundled(exe_dir: &Path, found: &[Manifest]) -> Vec<Manifest> {
    BUNDLED
        .iter()
        .filter(|(bin, _)| {
            exe_dir
                .join(format!("{bin}{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .filter_map(|(bin, text)| match Manifest::parse(text, exe_dir.to_path_buf()) {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::error!(plugin = bin, error = %e, "manifiesto incluido no válido");
                None
            }
        })
        .filter(|m| !found.iter().any(|f| f.name == m.name))
        .collect()
}

/// Si un plugin se arranca: `enabled` en su manifiesto y no está en `disabled_plugins`.
pub fn is_active(m: &Manifest, config: &Config) -> bool {
    m.enabled && !config.disabled_plugins.iter().any(|d| d == &m.name)
}

/// Arranca los plugins activos. Devuelve `None` si no hay ninguno.
pub fn start(
    dirs: &AppDirs,
    config: &Config,
    manifests: Vec<Manifest>,
    sink: impl Fn(HostEvent) + Send + Sync + 'static,
) -> Option<PluginHost> {
    let active: Vec<Manifest> = manifests.into_iter().filter(|m| is_active(m, config)).collect();
    if active.is_empty() {
        return None;
    }
    let opts = HostOptions::new(
        env!("CARGO_PKG_VERSION"),
        dirs.cache_dir().join("plugins"),
        dirs.data_dir().join("plugins"),
    );
    Some(PluginHost::start(active, opts, sink))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_incluidos_junto_al_ejecutable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(bundled(dir.path(), &[]).is_empty(), "sin play-yt al lado, nada");
        let exe = dir
            .path()
            .join(format!("play-yt{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&exe, b"").unwrap();
        let found = bundled(dir.path(), &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "youtube");
        assert!(found[0].enabled);
        assert_eq!(found[0].resolve_command(), exe);
        // Un manifiesto del usuario con el mismo nombre manda.
        assert!(bundled(dir.path(), &found).is_empty());
    }

    #[test]
    fn busca_tambien_junto_al_ejecutable() {
        let dirs = AppDirs::from_root(std::path::Path::new("/raiz"));
        let config = Config {
            plugin_dirs: vec!["/extra".into()],
            ..Config::default()
        };
        let v = plugin_dirs(&dirs, &config);
        assert_eq!(v[0], dirs.plugins_dir());
        assert_eq!(v[1], PathBuf::from("/extra"));
        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        assert_eq!(v.last(), Some(&exe_dir.join("plugins")));
    }
}

//! `plugin.toml`: descripción de un plugin y descubrimiento en carpetas.

use std::env::consts::EXE_SUFFIX;
use std::path::{Path, PathBuf};

use play_plugin_proto::Capability;
use serde::Deserialize;
use serde_json::Value;

/// Nombre del fichero de manifiesto dentro de la carpeta de cada plugin.
pub const MANIFEST_FILE: &str = "plugin.toml";

/// Un plugin descrito por su `plugin.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub name: String,
    /// Programa a ejecutar (ver [`Manifest::resolve_command`]).
    pub command: String,
    pub args: Vec<String>,
    pub capabilities: Vec<Capability>,
    pub enabled: bool,
    /// Tabla `[config]`, que se pasa en `initialize`.
    pub config: Value,
    /// Carpeta del plugin (la del `plugin.toml`).
    pub dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    config: toml::Table,
}

fn yes() -> bool {
    true
}

impl Manifest {
    /// Lee un `plugin.toml`.
    pub fn load(file: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let dir = file.parent().unwrap_or(Path::new(".")).to_path_buf();
        Self::parse(&text, dir).map_err(|e| format!("{}: {e}", file.display()))
    }

    pub fn parse(text: &str, dir: PathBuf) -> Result<Self, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| e.message().to_string())?;
        let name = raw.name.trim().to_string();
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(format!("nombre de plugin no válido: «{}»", raw.name));
        }
        if raw.command.trim().is_empty() {
            return Err("falta `command`".into());
        }
        let mut capabilities = Vec::new();
        for c in &raw.capabilities {
            match Capability::parse(c) {
                Some(c) if !capabilities.contains(&c) => capabilities.push(c),
                Some(_) => {}
                None => return Err(format!("capacidad desconocida: «{c}»")),
            }
        }
        let config = serde_json::to_value(raw.config).map_err(|e| e.to_string())?;
        Ok(Self {
            name,
            command: raw.command,
            args: raw.args,
            capabilities,
            enabled: raw.enabled,
            config,
            dir,
        })
    }

    pub fn file(&self) -> PathBuf {
        self.dir.join(MANIFEST_FILE)
    }

    /// Ruta del ejecutable: si `command` lleva carpetas, relativa a la del plugin; si es un
    /// nombre suelto, se busca en la carpeta del plugin, junto al ejecutable actual y, si no
    /// está en ninguna, se deja para que lo busque el sistema en el PATH.
    pub fn resolve_command(&self) -> PathBuf {
        let cmd = Path::new(&self.command);
        if cmd.is_absolute() {
            return cmd.to_path_buf();
        }
        if cmd.components().count() > 1 {
            return self.dir.join(cmd);
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let candidates = [Some(self.dir.clone()), exe_dir];
        for dir in candidates.iter().flatten() {
            for name in [self.command.clone(), format!("{}{EXE_SUFFIX}", self.command)] {
                let p = dir.join(name);
                if p.is_file() {
                    return p;
                }
            }
        }
        cmd.to_path_buf()
    }
}

/// Busca `<dir>/*/plugin.toml` en cada carpeta, en orden. Si dos plugins se llaman igual gana
/// el primero. Devuelve también los errores (manifiestos rotos, duplicados) para mostrarlos.
pub fn discover(dirs: &[PathBuf]) -> (Vec<Manifest>, Vec<String>) {
    let mut found: Vec<Manifest> = Vec::new();
    let mut errors = Vec::new();
    for dir in dirs {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path().join(MANIFEST_FILE))
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        for file in files {
            match Manifest::load(&file) {
                Ok(m) => match found.iter().find(|f| f.name == m.name) {
                    Some(prev) => errors.push(format!(
                        "plugin «{}» duplicado: se usa {} y se ignora {}",
                        m.name,
                        prev.file().display(),
                        file.display()
                    )),
                    None => found.push(m),
                },
                Err(e) => errors.push(e),
            }
        }
    }
    (found, errors)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn lee_un_manifiesto() {
        let m = Manifest::parse(
            r#"
            name = "echo"
            command = "play-echo"
            args = ["--x"]
            capabilities = ["search", "resolve", "search"]
            [config]
            file = "a.flac"
            n = 3
            "#,
            "/p/echo".into(),
        )
        .unwrap();
        assert_eq!(m.name, "echo");
        assert_eq!(m.args, ["--x"]);
        assert_eq!(m.capabilities, [Capability::Search, Capability::Resolve]);
        assert!(m.enabled);
        assert_eq!(m.config, json!({"file": "a.flac", "n": 3}));
    }

    #[test]
    fn errores() {
        let dir = PathBuf::from("/p");
        assert!(Manifest::parse("command = 'x'", dir.clone()).is_err());
        assert!(Manifest::parse("name = 'a b'\ncommand = 'x'", dir.clone()).is_err());
        assert!(Manifest::parse("name = 'a'\ncommand = 'x'\ncapabilities = ['volar']", dir.clone()).is_err());
        assert!(Manifest::parse("name = 'a'\ncommand = 'x'\notra = 1", dir).is_err());
    }

    #[test]
    fn resolucion_del_comando() {
        let tmp = tempfile::tempdir().unwrap();
        let mut m = Manifest::parse("name = 'a'\ncommand = 'bin/x'", tmp.path().into()).unwrap();
        assert_eq!(m.resolve_command(), tmp.path().join("bin/x"));
        m.command = "herramienta".into();
        assert_eq!(m.resolve_command(), PathBuf::from("herramienta"));
        let local = tmp.path().join(format!("herramienta{EXE_SUFFIX}"));
        std::fs::write(&local, "").unwrap();
        assert_eq!(m.resolve_command(), local);
    }

    #[test]
    fn descubrimiento_y_duplicados() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let write = |root: &Path, sub: &str, text: &str| {
            std::fs::create_dir_all(root.join(sub)).unwrap();
            std::fs::write(root.join(sub).join(MANIFEST_FILE), text).unwrap();
        };
        write(a.path(), "uno", "name = 'uno'\ncommand = 'x'");
        write(a.path(), "roto", "name = ");
        write(b.path(), "otro-uno", "name = 'uno'\ncommand = 'y'");
        write(b.path(), "dos", "name = 'dos'\ncommand = 'z'\nenabled = false");
        let (found, errors) = discover(&[a.path().into(), b.path().into(), "/no/existe".into()]);
        let names: Vec<_> = found.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["uno", "dos"]);
        assert_eq!(found[0].command, "x");
        assert!(!found[1].enabled);
        assert_eq!(errors.len(), 2, "{errors:?}");
    }
}

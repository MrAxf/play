//! Temas de colores.
//!
//! Un tema es un TOML con colores como cadenas (`"#rrggbb"`, nombres ANSI como `"lightred"`, un
//! índice `"42"` o `"reset"`). Hay cuatro incluidos y el usuario puede añadir más en
//! `<config>/themes/<nombre>.toml`; los campos que falten se toman del tema `base` (por defecto,
//! `default`).
//!
//! El tema activo vive en un `thread_local`: [`ui::render`](super::ui::render) instala el de la
//! `App` al empezar cada frame y los componentes piden los estilos con las funciones libres
//! ([`border`], [`dim`]…). Cada test corre en su hilo, así que no se pisan.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

use ratatui::style::{Color, Modifier, Style};
use serde::Deserialize;

pub const DEFAULT: &str = "default";

const BUILTIN: &[(&str, &str)] = &[
    ("default", include_str!("builtin/default.toml")),
    ("tokyo-night", include_str!("builtin/tokyo-night.toml")),
    ("gruvbox", include_str!("builtin/gruvbox.toml")),
    ("catppuccin", include_str!("builtin/catppuccin.toml")),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub name: String,
    pub fg: Color,
    pub dim: Color,
    pub title: Color,
    pub accent: Color,
    pub playing: Color,
    pub border: Color,
    /// Texto de la fila seleccionada en el panel con el foco (el fondo es `accent`).
    pub selection_fg: Color,
    /// Fondo de la fila seleccionada en un panel sin foco.
    pub inactive_bg: Color,
    pub error: Color,
    pub info: Color,
    pub warn: Color,
    /// Degradado del visualizador, de abajo arriba (al menos un color).
    pub visualizer: Vec<Color>,
}

/// Lo que se lee del TOML: todo opcional, lo que falte sale de `base`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    base: Option<String>,
    fg: Option<String>,
    dim: Option<String>,
    title: Option<String>,
    accent: Option<String>,
    playing: Option<String>,
    border: Option<String>,
    selection_fg: Option<String>,
    inactive_bg: Option<String>,
    error: Option<String>,
    info: Option<String>,
    warn: Option<String>,
    visualizer: Option<Vec<String>>,
}

fn color(field: &str, s: &str) -> Result<Color, String> {
    Color::from_str(s.trim()).map_err(|_| format!("{field}: color no válido «{s}»"))
}

impl Theme {
    /// Aplica un TOML sobre `base`.
    fn parse_over(name: &str, text: &str, base: &Theme) -> Result<Theme, String> {
        let f: ThemeFile = toml::from_str(text).map_err(|e| e.message().to_owned())?;
        let mut t = base.clone();
        t.name = name.to_owned();
        let fields: [(&str, &Option<String>, &mut Color); 11] = [
            ("fg", &f.fg, &mut t.fg),
            ("dim", &f.dim, &mut t.dim),
            ("title", &f.title, &mut t.title),
            ("accent", &f.accent, &mut t.accent),
            ("playing", &f.playing, &mut t.playing),
            ("border", &f.border, &mut t.border),
            ("selection_fg", &f.selection_fg, &mut t.selection_fg),
            ("inactive_bg", &f.inactive_bg, &mut t.inactive_bg),
            ("error", &f.error, &mut t.error),
            ("info", &f.info, &mut t.info),
            ("warn", &f.warn, &mut t.warn),
        ];
        for (field, value, slot) in fields {
            if let Some(v) = value {
                *slot = color(field, v)?;
            }
        }
        if let Some(v) = &f.visualizer {
            if v.is_empty() {
                return Err("visualizer: hace falta al menos un color".into());
            }
            t.visualizer = v
                .iter()
                .map(|c| color("visualizer", c))
                .collect::<Result<_, _>>()?;
        }
        Ok(t)
    }

    /// Lee la clave `base` de un TOML de tema (para resolver la herencia).
    fn base_of(text: &str) -> Option<String> {
        toml::from_str::<ThemeFile>(text).ok().and_then(|f| f.base)
    }

    pub fn border(&self) -> Style {
        Style::new().fg(self.border)
    }

    pub fn border_focused(&self) -> Style {
        Style::new().fg(self.accent)
    }

    pub fn title(&self) -> Style {
        Style::new().fg(self.title)
    }

    pub fn title_focused(&self) -> Style {
        Style::new().fg(self.accent).add_modifier(Modifier::BOLD)
    }
}

impl Default for Theme {
    fn default() -> Self {
        // Valores de respaldo; el TOML de `default` los repite y es la fuente de verdad.
        let fallback = Theme {
            name: DEFAULT.into(),
            fg: Color::Reset,
            dim: Color::DarkGray,
            title: Color::Gray,
            accent: Color::Cyan,
            playing: Color::LightGreen,
            border: Color::DarkGray,
            selection_fg: Color::Black,
            inactive_bg: Color::DarkGray,
            error: Color::LightRed,
            info: Color::Yellow,
            warn: Color::LightYellow,
            visualizer: vec![Color::Cyan],
        };
        Theme::parse_over(DEFAULT, BUILTIN[0].1, &fallback).expect("el tema por defecto es válido")
    }
}

/// Todos los temas disponibles: los incluidos y los del usuario.
#[derive(Debug, Clone)]
pub struct ThemeSet {
    themes: BTreeMap<String, Theme>,
}

impl Default for ThemeSet {
    fn default() -> Self {
        Self::builtin()
    }
}

impl ThemeSet {
    pub fn builtin() -> Self {
        let mut set = ThemeSet {
            themes: BTreeMap::new(),
        };
        let sources: Vec<(String, String)> = BUILTIN
            .iter()
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .collect();
        let errors = set.add_all(sources);
        debug_assert!(errors.is_empty(), "temas incluidos inválidos: {errors:?}");
        set
    }

    /// Los incluidos más los `*.toml` de `dir` (que sustituyen a uno incluido si se llaman
    /// igual). Devuelve también los errores de los ficheros que no se pudieron leer.
    pub fn load(dir: &Path) -> (Self, Vec<String>) {
        let mut set = Self::builtin();
        let mut errors = Vec::new();
        let mut sources = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                    continue;
                }
                let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                match std::fs::read_to_string(&path) {
                    Ok(text) => sources.push((name.to_owned(), text)),
                    Err(e) => errors.push(format!("tema {}: {e}", path.display())),
                }
            }
        }
        errors.extend(set.add_all(sources));
        (set, errors)
    }

    /// Añade temas resolviendo `base`, que puede ser otro tema del mismo lote: se aplaza el que
    /// depende de uno aún pendiente.
    fn add_all(&mut self, mut pending: Vec<(String, String)>) -> Vec<String> {
        let mut errors = Vec::new();
        let fallback = Theme::default();
        loop {
            let names: Vec<String> = pending.iter().map(|(n, _)| n.clone()).collect();
            let (ready, wait): (Vec<_>, Vec<_>) = pending.into_iter().partition(|(name, text)| {
                let base = Theme::base_of(text).unwrap_or_else(|| DEFAULT.into());
                base == *name || !names.contains(&base)
            });
            if ready.is_empty() {
                for (name, _) in wait {
                    errors.push(format!("tema «{name}»: herencia circular en `base`"));
                }
                break;
            }
            for (name, text) in ready {
                let base_name = Theme::base_of(&text).unwrap_or_else(|| DEFAULT.into());
                let base = if base_name == name {
                    &fallback
                } else {
                    match self.themes.get(&base_name) {
                        Some(b) => b,
                        None => {
                            errors.push(format!("tema «{name}»: no existe el tema base «{base_name}»"));
                            continue;
                        }
                    }
                };
                match Theme::parse_over(&name, &text, base) {
                    Ok(t) => {
                        self.themes.insert(name, t);
                    }
                    Err(e) => errors.push(format!("tema «{name}»: {e}")),
                }
            }
            pending = wait;
            if pending.is_empty() {
                break;
            }
        }
        errors
    }

    pub fn get(&self, name: &str) -> Option<&Theme> {
        self.themes.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.themes.keys().map(String::as_str)
    }
}

// ---------------------------------------------------------------- tema activo

thread_local! {
    static CURRENT: RefCell<Theme> = RefCell::new(Theme::default());
}

/// Instala `theme` como tema activo de este hilo (si ha cambiado).
pub fn install(theme: &Theme) {
    CURRENT.with(|c| {
        if *c.borrow() != *theme {
            *c.borrow_mut() = theme.clone();
        }
    });
}

pub fn with<R>(f: impl FnOnce(&Theme) -> R) -> R {
    CURRENT.with(|c| f(&c.borrow()))
}

fn fg(pick: impl FnOnce(&Theme) -> Color) -> Style {
    with(|t| Style::new().fg(pick(t)))
}

#[cfg(test)]
pub fn accent() -> Color {
    with(|t| t.accent)
}

pub fn border() -> Style {
    with(Theme::border)
}

pub fn border_focused() -> Style {
    with(Theme::border_focused)
}

pub fn title() -> Style {
    with(Theme::title)
}

pub fn title_focused() -> Style {
    with(Theme::title_focused)
}

pub fn text() -> Style {
    fg(|t| t.fg)
}

pub fn dim() -> Style {
    fg(|t| t.dim)
}

pub fn header() -> Style {
    fg(|t| t.title).add_modifier(Modifier::BOLD)
}

/// Fila seleccionada en el panel con el foco.
pub fn selected_focused() -> Style {
    with(|t| Style::new().fg(t.selection_fg).bg(t.accent))
}

/// Fila seleccionada en un panel sin foco.
pub fn selected() -> Style {
    with(|t| Style::new().bg(t.inactive_bg))
}

pub fn playing() -> Style {
    fg(|t| t.playing).add_modifier(Modifier::BOLD)
}

pub fn tab() -> Style {
    fg(|t| t.title)
}

pub fn tab_active() -> Style {
    selected_focused().add_modifier(Modifier::BOLD)
}

pub fn error() -> Style {
    fg(|t| t.error)
}

pub fn info() -> Style {
    fg(|t| t.info)
}

pub fn warn() -> Style {
    fg(|t| t.warn)
}

pub fn strong() -> Style {
    text().add_modifier(Modifier::BOLD)
}

/// Botón de un modo activo (shuffle, repeat).
pub fn active() -> Style {
    fg(|t| t.accent).add_modifier(Modifier::BOLD)
}

/// Fila sobre la que se soltará la que se está arrastrando.
pub fn drop_target() -> Style {
    with(|t| Style::new().fg(t.accent).bg(t.inactive_bg)).add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn los_incluidos_son_validos() {
        let set = ThemeSet::builtin();
        let names: Vec<_> = set.names().collect();
        assert_eq!(names, ["catppuccin", "default", "gruvbox", "tokyo-night"]);
        for (name, text) in BUILTIN {
            let t = Theme::parse_over(name, text, &Theme::default()).unwrap();
            assert!(!t.visualizer.is_empty());
        }
        assert_eq!(set.get("gruvbox").unwrap().accent, Color::Rgb(0xfa, 0xbd, 0x2f));
        // El tema por defecto conserva los colores de la fase 3.
        let d = Theme::default();
        assert_eq!(d.accent, Color::Cyan);
        assert_eq!(d.playing, Color::LightGreen);
    }

    #[test]
    fn color_invalido_nombra_el_campo() {
        let err = Theme::parse_over("x", "accent = \"#zz0000\"", &Theme::default()).unwrap_err();
        assert!(err.contains("accent"), "{err}");
        let err = Theme::parse_over("x", "visualizer = []", &Theme::default()).unwrap_err();
        assert!(err.contains("visualizer"), "{err}");
        let err = Theme::parse_over("x", "acent = \"red\"", &Theme::default()).unwrap_err();
        assert!(err.contains("acent"), "{err}");
    }

    #[test]
    fn temas_de_usuario() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("gruvbox.toml"), "accent = \"red\"").unwrap();
        std::fs::write(
            dir.path().join("mio.toml"),
            "base = \"tokyo-night\"\nplaying = \"#010203\"",
        )
        .unwrap();
        std::fs::write(dir.path().join("roto.toml"), "accent = 3").unwrap();
        std::fs::write(dir.path().join("notas.txt"), "no es un tema").unwrap();
        let (set, errors) = ThemeSet::load(dir.path());
        // Sustituye al incluido: lo que no define sale de `default`.
        let g = set.get("gruvbox").unwrap();
        assert_eq!(g.accent, Color::Red);
        assert_eq!(g.playing, Color::LightGreen);
        // Hereda de otro tema.
        let mio = set.get("mio").unwrap();
        assert_eq!(mio.playing, Color::Rgb(1, 2, 3));
        assert_eq!(mio.accent, set.get("tokyo-night").unwrap().accent);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("roto"));
        assert!(set.get("roto").is_none());
    }

    #[test]
    fn el_tema_activo_es_por_hilo() {
        let g = ThemeSet::builtin().get("gruvbox").unwrap().clone();
        install(&g);
        assert_eq!(accent(), g.accent);
        std::thread::spawn(|| assert_eq!(accent(), Color::Cyan))
            .join()
            .unwrap();
        install(&Theme::default());
    }
}

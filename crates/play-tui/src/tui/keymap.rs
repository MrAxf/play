//! Atajos de teclado configurables (`keymap.toml`) y su presentación en la ayuda (`?`).
//!
//! Solo se configuran las teclas del modo normal; Ctrl+C, los overlays (ayuda, paleta,
//! confirmación) y la barra de búsqueda tienen teclas fijas.
//!
//! ```toml
//! [keys]                 # acción → tecla o lista (sustituye a las de por defecto)
//! next = ["n", "ctrl+right"]
//! quit = []              # desactivar
//! [commands]             # tecla → comando de la paleta
//! "ctrl+t" = "theme gruvbox"
//! ```

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;

/// Lo que puede hacer una tecla del modo normal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyAction {
    Quit,
    Down,
    Up,
    PageDown,
    PageUp,
    First,
    Last,
    NextPane,
    PrevPane,
    Activate,
    Back,
    TogglePause,
    Next,
    Prev,
    SeekBack,
    SeekForward,
    VolumeUp,
    VolumeDown,
    Search,
    Rescan,
    Help,
    Palette,
    CycleViz,
    Shuffle,
    Repeat,
    Enqueue,
    PlayShuffled,
    MoveDown,
    MoveUp,
    Remove,
    Download,
    DownloadAll,
    ClearFinished,
    AddToPlaylist,
    /// Abrir la vista raíz `n` (0 = canciones … 5 = playlists).
    Root(u8),
}

/// Lo que hay asignado a una tecla.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bound {
    Action(KeyAction),
    /// Una línea de la paleta de comandos («theme gruvbox»).
    Command(String),
}

struct ActionDef {
    action: KeyAction,
    name: &'static str,
    desc: &'static str,
    keys: &'static [&'static str],
}

const fn def(
    action: KeyAction,
    name: &'static str,
    desc: &'static str,
    keys: &'static [&'static str],
) -> ActionDef {
    ActionDef {
        action,
        name,
        desc,
        keys,
    }
}

use KeyAction as A;

/// Todas las acciones, con su nombre en `keymap.toml`, su descripción y sus teclas por
/// defecto. El orden es el de la ayuda.
const ACTIONS: &[ActionDef] = &[
    def(A::Down, "down", "bajar", &["j", "down"]),
    def(A::Up, "up", "subir", &["k", "up"]),
    def(A::PageDown, "page-down", "página abajo", &["pgdn"]),
    def(A::PageUp, "page-up", "página arriba", &["pgup"]),
    def(A::First, "first", "primera fila", &["g", "home"]),
    def(A::Last, "last", "última fila", &["G", "end"]),
    def(A::NextPane, "next-pane", "panel siguiente", &["tab", "l"]),
    def(A::PrevPane, "prev-pane", "panel anterior", &["shift+tab", "h"]),
    def(A::Activate, "activate", "abrir / reproducir", &["enter"]),
    def(A::Back, "back", "volver atrás", &["esc", "backspace"]),
    def(A::Root(0), "root-1", "ir a canciones", &["1"]),
    def(A::Root(1), "root-2", "ir a artistas", &["2"]),
    def(A::Root(2), "root-3", "ir a álbumes", &["3"]),
    def(A::Root(3), "root-4", "ir a géneros", &["4"]),
    def(A::Root(4), "root-5", "ir a años", &["5"]),
    def(A::Root(5), "root-6", "ir a playlists", &["6"]),
    def(A::TogglePause, "toggle-pause", "reproducir / pausa", &["space"]),
    def(A::Next, "next", "pista siguiente", &["n"]),
    def(A::Prev, "prev", "pista anterior", &["p"]),
    def(A::SeekBack, "seek-back", "retroceder 5 s", &["left"]),
    def(A::SeekForward, "seek-forward", "avanzar 5 s", &["right"]),
    def(A::VolumeUp, "volume-up", "subir volumen", &["+", "="]),
    def(A::VolumeDown, "volume-down", "bajar volumen", &["-"]),
    def(A::Shuffle, "shuffle", "aleatorio sí / no", &["s"]),
    def(A::Repeat, "repeat", "repetir: no → todo → una", &["r"]),
    def(
        A::Enqueue,
        "enqueue",
        "añadir a la cola (pista o colección)",
        &["a"],
    ),
    def(
        A::PlayShuffled,
        "play-shuffled",
        "reproducir la colección en aleatorio",
        &["A"],
    ),
    def(
        A::AddToPlaylist,
        "add-to-playlist",
        "añadir a una playlist",
        &["o"],
    ),
    def(A::MoveDown, "move-down", "mover abajo (cola, playlist)", &["J"]),
    def(A::MoveUp, "move-up", "mover arriba (cola, playlist)", &["K"]),
    def(
        A::Remove,
        "remove",
        "quitar (cola, playlist) o borrar / cancelar",
        &["x", "delete"],
    ),
    def(
        A::Search,
        "search",
        "buscar (artist: album: year:1990..2000 -genre:)",
        &["/"],
    ),
    def(A::Rescan, "rescan", "reescanear las carpetas", &["R"]),
    def(
        A::Download,
        "download",
        "descargar la pista (también en la cola)",
        &["d"],
    ),
    def(
        A::DownloadAll,
        "download-all",
        "descargar todas las pistas de la lista",
        &["D"],
    ),
    def(
        A::ClearFinished,
        "clear-finished",
        "quitar las descargas terminadas",
        &["C"],
    ),
    def(A::CycleViz, "cycle-viz", "modo del visualizador", &["v"]),
    def(A::Palette, "palette", "paleta de comandos", &[":"]),
    def(A::Help, "help", "esta ayuda", &["?"]),
    def(A::Quit, "quit", "salir (Ctrl+C siempre sale)", &["q"]),
];

fn action_def(a: KeyAction) -> &'static ActionDef {
    ACTIONS
        .iter()
        .find(|d| d.action == a)
        .expect("toda acción está en ACTIONS")
}

impl KeyAction {
    pub fn name(self) -> &'static str {
        action_def(self).name
    }

    pub fn desc(self) -> &'static str {
        action_def(self).desc
    }

    pub fn from_name(name: &str) -> Option<Self> {
        ACTIONS.iter().find(|d| d.name == name).map(|d| d.action)
    }
}

// -------------------------------------------------------------------- teclas

/// Una tecla con sus modificadores, normalizada para comparar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeySpec {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

impl KeySpec {
    pub fn new(code: KeyCode, mods: KeyModifiers) -> Self {
        let mut mods = mods & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        let code = match code {
            // Mayúsculas: según el terminal llegan con SHIFT o sin él; el carácter manda.
            KeyCode::Char(c) => {
                mods.remove(KeyModifiers::SHIFT);
                KeyCode::Char(c)
            }
            KeyCode::BackTab => {
                mods.remove(KeyModifiers::SHIFT);
                KeyCode::BackTab
            }
            KeyCode::Tab if mods.contains(KeyModifiers::SHIFT) => {
                mods.remove(KeyModifiers::SHIFT);
                KeyCode::BackTab
            }
            other => other,
        };
        Self { code, mods }
    }

    pub fn from_event(k: &KeyEvent) -> Self {
        Self::new(k.code, k.modifiers)
    }

    /// Lee «ctrl+shift+x», «space», «enter», «f5», «?», «pgdn», «+», «ctrl++»…
    pub fn parse(text: &str) -> Result<Self, String> {
        let s = text.trim();
        if s.is_empty() {
            return Err("tecla vacía".into());
        }
        let (mods_part, key) = if s == "+" {
            ("", "+")
        } else if let Some(m) = s.strip_suffix("++") {
            (m, "+")
        } else {
            match s.rsplit_once('+') {
                Some((m, k)) if !k.is_empty() => (m, k),
                _ => ("", s),
            }
        };
        let mut mods = KeyModifiers::NONE;
        for m in mods_part.split('+').filter(|m| !m.is_empty()) {
            mods |= match m.trim().to_lowercase().as_str() {
                "ctrl" | "control" => KeyModifiers::CONTROL,
                "alt" => KeyModifiers::ALT,
                "shift" => KeyModifiers::SHIFT,
                other => return Err(format!("modificador desconocido «{other}» en «{text}»")),
            };
        }
        let mut chars = key.chars();
        let code = match (chars.next(), chars.next()) {
            (Some(c), None) => {
                if mods.contains(KeyModifiers::SHIFT) && c.is_lowercase() {
                    KeyCode::Char(c.to_uppercase().next().unwrap_or(c))
                } else {
                    KeyCode::Char(c)
                }
            }
            _ => named_key(&key.to_lowercase()).ok_or_else(|| format!("tecla desconocida «{text}»"))?,
        };
        Ok(Self::new(code, mods))
    }

    /// Texto corto para la ayuda («Ctrl+T», «↓», «Espacio»).
    pub fn label(&self) -> String {
        let mut out = String::new();
        if self.mods.contains(KeyModifiers::CONTROL) {
            out.push_str("Ctrl+");
        }
        if self.mods.contains(KeyModifiers::ALT) {
            out.push_str("Alt+");
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            out.push('⇧');
        }
        let key = match self.code {
            KeyCode::Char(' ') => "Espacio".into(),
            KeyCode::Char(c) => c.to_string(),
            KeyCode::Enter => "Enter".into(),
            KeyCode::Esc => "Esc".into(),
            KeyCode::Tab => "Tab".into(),
            KeyCode::BackTab => "⇧Tab".into(),
            KeyCode::Backspace => "⌫".into(),
            KeyCode::Delete => "Supr".into(),
            KeyCode::Insert => "Insert".into(),
            KeyCode::Home => "Inicio".into(),
            KeyCode::End => "Fin".into(),
            KeyCode::PageUp => "RePág".into(),
            KeyCode::PageDown => "AvPág".into(),
            KeyCode::Up => "↑".into(),
            KeyCode::Down => "↓".into(),
            KeyCode::Left => "←".into(),
            KeyCode::Right => "→".into(),
            KeyCode::F(n) => format!("F{n}"),
            other => format!("{other:?}"),
        };
        out.push_str(&key);
        out
    }
}

const NAMED: &[(&str, KeyCode)] = &[
    ("space", KeyCode::Char(' ')),
    ("enter", KeyCode::Enter),
    ("return", KeyCode::Enter),
    ("esc", KeyCode::Esc),
    ("escape", KeyCode::Esc),
    ("tab", KeyCode::Tab),
    ("backtab", KeyCode::BackTab),
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("del", KeyCode::Delete),
    ("supr", KeyCode::Delete),
    ("insert", KeyCode::Insert),
    ("ins", KeyCode::Insert),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pgup", KeyCode::PageUp),
    ("pageup", KeyCode::PageUp),
    ("pgdn", KeyCode::PageDown),
    ("pagedown", KeyCode::PageDown),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
];

fn named_key(name: &str) -> Option<KeyCode> {
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
        && (1..=24).contains(&n)
    {
        return Some(KeyCode::F(n));
    }
    NAMED.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// Forma que se vuelve a leer con [`KeySpec::parse`] (para `play keys`).
impl fmt::Display for KeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mods.contains(KeyModifiers::CONTROL) {
            f.write_str("ctrl+")?;
        }
        if self.mods.contains(KeyModifiers::ALT) {
            f.write_str("alt+")?;
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            f.write_str("shift+")?;
        }
        match self.code {
            KeyCode::Char(' ') => f.write_str("space"),
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::BackTab => f.write_str("shift+tab"),
            KeyCode::F(n) => write!(f, "f{n}"),
            code => {
                let name = NAMED.iter().find(|(_, c)| *c == code).map_or("?", |(n, _)| *n);
                f.write_str(name)
            }
        }
    }
}

// -------------------------------------------------------------------- keymap

/// Grupo de la ayuda.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyGroup {
    pub title: &'static str,
    pub keys: Vec<(String, String)>,
}

/// Elemento de la ayuda: una acción (con sus teclas actuales) o un texto fijo.
enum HelpItem {
    Act(KeyAction),
    /// Las seis vistas raíz, en una línea si cada una tiene una sola tecla.
    Roots,
    Text(&'static str, &'static str),
}

use HelpItem::{Act, Roots, Text};

const HELP: &[(&str, &[HelpItem])] = &[
    (
        "Navegación",
        &[
            Act(A::Down),
            Act(A::Up),
            Act(A::PageDown),
            Act(A::PageUp),
            Act(A::First),
            Act(A::Last),
            Act(A::NextPane),
            Act(A::PrevPane),
            Act(A::Activate),
            Act(A::Back),
            Roots,
        ],
    ),
    (
        "Reproducción",
        &[
            Act(A::TogglePause),
            Act(A::Next),
            Act(A::Prev),
            Act(A::SeekBack),
            Act(A::SeekForward),
            Act(A::VolumeUp),
            Act(A::VolumeDown),
            Act(A::Shuffle),
            Act(A::Repeat),
            Text(":device", "elegir la salida de audio"),
        ],
    ),
    (
        "Cola y playlists",
        &[
            Act(A::Enqueue),
            Act(A::PlayShuffled),
            Act(A::AddToPlaylist),
            Act(A::MoveDown),
            Act(A::MoveUp),
            Act(A::Remove),
        ],
    ),
    ("Biblioteca", &[Act(A::Search), Act(A::Rescan)]),
    (
        "Fuentes (plugins)",
        &[
            Text("/ … Enter", "buscar en la fuente abierta (o pegar una URL)"),
            Text("/playlist:…", "buscar playlists; Enter abre una"),
            Act(A::Download),
            Act(A::DownloadAll),
            Text(":plugins", "estado de los plugins"),
            Text(":plugin-restart", "reiniciar un plugin caído"),
        ],
    ),
    (
        "Descargas",
        &[
            Text("Enter", "reproducir la descargada / reintentar"),
            Act(A::ClearFinished),
            Text(":downloads", "abrir la vista de descargas"),
        ],
    ),
    (
        "Vista",
        &[Act(A::CycleViz), Act(A::Palette), Act(A::Help), Act(A::Quit)],
    ),
    (
        "Ratón",
        &[
            Text("clic", "seleccionar / enfocar"),
            Text("doble clic", "abrir / reproducir"),
            Text("rueda", "desplazar (sobre el volumen, cambiarlo)"),
            Text("barra de progreso", "clic o arrastre para saltar"),
            Text("cabecera", "ordenar por esa columna"),
            Text("arrastrar fila", "reordenar la cola o la playlist"),
            Text("⤮ / ↻", "aleatorio / repetir"),
            Text("visualizador", "cambiar de modo"),
        ],
    ),
];

/// Teclas asignadas: por acción (en orden, para la ayuda) y su índice inverso.
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    actions: Vec<(KeyAction, Vec<KeySpec>)>,
    commands: Vec<(KeySpec, String)>,
    by_key: HashMap<KeySpec, Bound>,
}

impl Default for Keymap {
    fn default() -> Self {
        let actions = ACTIONS
            .iter()
            .map(|d| {
                let keys = d
                    .keys
                    .iter()
                    .map(|k| KeySpec::parse(k).expect("las teclas por defecto son válidas"))
                    .collect();
                (d.action, keys)
            })
            .collect();
        let mut km = Self {
            actions,
            commands: Vec::new(),
            by_key: HashMap::new(),
        };
        km.reindex();
        km
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct KeymapFile {
    keys: BTreeMap<String, OneOrMany>,
    commands: BTreeMap<String, String>,
}

impl Keymap {
    /// Lee `keymap.toml`. Si no existe, el de por defecto. Los errores no impiden arrancar:
    /// se devuelven como avisos y se ignora lo que esté mal.
    pub fn load(path: &Path) -> (Self, Vec<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Self::default(), vec![]),
            Err(e) => (
                Self::default(),
                vec![format!("no se pudo leer {}: {e}", path.display())],
            ),
        }
    }

    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let mut km = Self::default();
        let mut warnings = Vec::new();
        let file: KeymapFile = match toml::from_str(text) {
            Ok(f) => f,
            Err(e) => return (km, vec![format!("keymap.toml: {}", e.message())]),
        };
        for (name, keys) in file.keys {
            let Some(action) = KeyAction::from_name(&name) else {
                warnings.push(format!("keymap.toml: acción desconocida «{name}»"));
                continue;
            };
            let list = match keys {
                OneOrMany::One(k) => vec![k],
                OneOrMany::Many(v) => v,
            };
            let mut specs = Vec::new();
            for k in list {
                match KeySpec::parse(&k) {
                    Ok(s) => specs.push(s),
                    Err(e) => warnings.push(format!("keymap.toml ({name}): {e}")),
                }
            }
            for s in &specs {
                km.unbind(*s);
            }
            if let Some((_, keys)) = km.actions.iter_mut().find(|(a, _)| *a == action) {
                *keys = specs;
            }
        }
        for (key, cmd) in file.commands {
            match KeySpec::parse(&key) {
                Ok(s) => {
                    km.unbind(s);
                    km.commands.push((s, cmd.trim().to_owned()));
                }
                Err(e) => warnings.push(format!("keymap.toml (commands): {e}")),
            }
        }
        km.reindex();
        (km, warnings)
    }

    /// Quita la tecla de donde estuviera asignada.
    fn unbind(&mut self, key: KeySpec) {
        for (_, keys) in &mut self.actions {
            keys.retain(|k| *k != key);
        }
        self.commands.retain(|(k, _)| *k != key);
    }

    fn reindex(&mut self) {
        self.by_key.clear();
        for (a, keys) in &self.actions {
            for k in keys {
                self.by_key.insert(*k, Bound::Action(*a));
            }
        }
        for (k, cmd) in &self.commands {
            self.by_key.insert(*k, Bound::Command(cmd.clone()));
        }
    }

    pub fn lookup(&self, k: &KeyEvent) -> Option<&Bound> {
        self.by_key.get(&KeySpec::from_event(k))
    }

    pub fn keys_of(&self, action: KeyAction) -> &[KeySpec] {
        self.actions
            .iter()
            .find(|(a, _)| *a == action)
            .map_or(&[], |(_, k)| k.as_slice())
    }

    /// Grupos de la ayuda con las teclas actuales. Las acciones sin tecla no aparecen.
    pub fn help(&self) -> Vec<KeyGroup> {
        let mut groups: Vec<KeyGroup> = HELP
            .iter()
            .map(|(title, items)| KeyGroup {
                title,
                keys: items
                    .iter()
                    .flat_map(|item| match item {
                        Act(a) => self.help_line(*a).into_iter().collect::<Vec<_>>(),
                        Roots => {
                            let roots: Vec<KeyAction> = (0..6).map(A::Root).collect();
                            if roots.iter().all(|a| self.keys_of(*a).len() == 1) {
                                let keys: Vec<String> =
                                    roots.iter().map(|a| self.keys_of(*a)[0].label()).collect();
                                vec![(
                                    keys.join(" "),
                                    "canciones, artistas, álbumes, géneros, años, playlists".to_owned(),
                                )]
                            } else {
                                roots.iter().filter_map(|a| self.help_line(*a)).collect()
                            }
                        }
                        Text(k, d) => vec![((*k).to_owned(), (*d).to_owned())],
                    })
                    .collect(),
            })
            .collect();
        if !self.commands.is_empty() {
            let keys = self
                .commands
                .iter()
                .map(|(k, c)| (k.label(), format!(":{c}")))
                .collect();
            // Antes del ratón, que siempre va al final.
            let at = groups.len() - 1;
            groups.insert(
                at,
                KeyGroup {
                    title: "Comandos",
                    keys,
                },
            );
        }
        groups
    }

    fn help_line(&self, a: KeyAction) -> Option<(String, String)> {
        let keys = self.keys_of(a);
        (!keys.is_empty()).then(|| {
            let label: Vec<String> = keys.iter().map(KeySpec::label).collect();
            (label.join(" / "), a.desc().to_owned())
        })
    }

    /// Atajos de la línea de estado («/ buscar · : comandos · …») con las teclas actuales.
    pub fn hints(&self, long: bool) -> String {
        const LONG: &[(&[KeyAction], &str)] = &[
            (&[A::Search], "buscar"),
            (&[A::Palette], "comandos"),
            (&[A::TogglePause], "pausa"),
            (&[A::Next, A::Prev], "pista"),
            (&[A::Enqueue], "cola"),
            (&[A::Shuffle, A::Repeat], "aleat./rep."),
            (&[A::Help], "ayuda"),
            (&[A::Quit], "salir"),
        ];
        const SHORT: &[(&[KeyAction], &str)] = &[
            (&[A::Search], "buscar"),
            (&[A::Palette], "comandos"),
            (&[A::Help], "ayuda"),
            (&[A::Quit], "salir"),
        ];
        let items = if long { LONG } else { SHORT };
        items
            .iter()
            .filter_map(|(acts, text)| {
                let keys: Vec<String> = acts
                    .iter()
                    .filter_map(|a| self.keys_of(*a).first())
                    .map(|k| match k.code {
                        KeyCode::Char(' ') if k.mods.is_empty() => "␣".to_owned(),
                        _ => k.label(),
                    })
                    .collect();
                (keys.len() == acts.len()).then(|| format!("{} {text}", keys.join("/")))
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// El keymap en formato `keymap.toml` (lo imprime `play keys`).
    pub fn to_toml(&self) -> String {
        let mut out = String::from(
            "# keymap de play: acción = tecla o lista de teclas ([] la desactiva).\n\
             # Teclas: letras, «space», «enter», «esc», «tab», «shift+tab», «backspace»,\n\
             # «delete», «home», «end», «pgup», «pgdn», «up», «down», «left», «right», «f1»…,\n\
             # con modificadores «ctrl+», «alt+», «shift+».\n\n[keys]\n",
        );
        for (a, keys) in &self.actions {
            let list: Vec<String> = keys.iter().map(|k| toml_str(&k.to_string())).collect();
            out.push_str(&format!("{} = [{}]  # {}\n", a.name(), list.join(", "), a.desc()));
        }
        out.push_str(
            "\n# Tecla = comando de la paleta (p. ej. \"ctrl+t\" = \"theme gruvbox\").\n[commands]\n",
        );
        for (k, cmd) in &self.commands {
            out.push_str(&format!("{} = {}\n", toml_str(&k.to_string()), toml_str(cmd)));
        }
        out
    }
}

fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_owned()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    fn action(km: &Keymap, code: KeyCode, mods: KeyModifiers) -> Option<KeyAction> {
        match km.lookup(&ev(code, mods)) {
            Some(Bound::Action(a)) => Some(*a),
            _ => None,
        }
    }

    #[test]
    fn lee_teclas() {
        let p = |s| KeySpec::parse(s).unwrap();
        assert_eq!(
            p("ctrl+t"),
            KeySpec::new(KeyCode::Char('t'), KeyModifiers::CONTROL)
        );
        assert_eq!(
            p("Ctrl+Alt+F5"),
            KeySpec::new(KeyCode::F(5), KeyModifiers::CONTROL | KeyModifiers::ALT)
        );
        assert_eq!(p("space"), KeySpec::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(p("+"), KeySpec::new(KeyCode::Char('+'), KeyModifiers::NONE));
        assert_eq!(
            p("ctrl++"),
            KeySpec::new(KeyCode::Char('+'), KeyModifiers::CONTROL)
        );
        assert_eq!(p("shift+j"), p("J"));
        assert_eq!(p("shift+tab"), KeySpec::new(KeyCode::BackTab, KeyModifiers::NONE));
        assert_eq!(p("PgDn"), KeySpec::new(KeyCode::PageDown, KeyModifiers::NONE));
        assert!(KeySpec::parse("hyper+x").is_err());
        assert!(KeySpec::parse("nada").is_err());
        assert!(KeySpec::parse("").is_err());
    }

    #[test]
    fn display_se_puede_volver_a_leer() {
        for s in [
            "ctrl+t",
            "space",
            "shift+tab",
            "f12",
            "+",
            "ctrl++",
            "J",
            "alt+left",
            "pgdn",
            "?",
        ] {
            let k = KeySpec::parse(s).unwrap();
            assert_eq!(KeySpec::parse(&k.to_string()).unwrap(), k, "{s} → {k}");
        }
    }

    #[test]
    fn mayusculas_con_o_sin_shift() {
        let km = Keymap::default();
        assert_eq!(
            action(&km, KeyCode::Char('J'), KeyModifiers::SHIFT),
            Some(A::MoveDown)
        );
        assert_eq!(
            action(&km, KeyCode::Char('J'), KeyModifiers::NONE),
            Some(A::MoveDown)
        );
        assert_eq!(
            action(&km, KeyCode::BackTab, KeyModifiers::SHIFT),
            Some(A::PrevPane)
        );
        assert_eq!(action(&km, KeyCode::Char('j'), KeyModifiers::CONTROL), None);
    }

    #[test]
    fn por_defecto_todas_las_acciones_tienen_tecla_unica() {
        let km = Keymap::default();
        let total: usize = km.actions.iter().map(|(_, k)| k.len()).sum();
        assert_eq!(total, km.by_key.len(), "ninguna tecla repetida");
        assert!(km.actions.iter().all(|(_, k)| !k.is_empty()));
        assert_eq!(
            action(&km, KeyCode::Char('6'), KeyModifiers::NONE),
            Some(A::Root(5))
        );
    }

    #[test]
    fn sobrescribe_desactiva_y_reasigna() {
        let (km, warnings) = Keymap::parse(
            r#"
            [keys]
            next = ["N", "ctrl+right"]
            quit = []
            shuffle = "q"
            [commands]
            "ctrl+t" = "theme gruvbox"
            "#,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(action(&km, KeyCode::Char('n'), KeyModifiers::NONE), None);
        assert_eq!(action(&km, KeyCode::Char('N'), KeyModifiers::NONE), Some(A::Next));
        assert_eq!(action(&km, KeyCode::Right, KeyModifiers::CONTROL), Some(A::Next));
        // «N» era… nada; «q» pasa de salir a aleatorio.
        assert_eq!(
            action(&km, KeyCode::Char('q'), KeyModifiers::NONE),
            Some(A::Shuffle)
        );
        assert_eq!(action(&km, KeyCode::Char('s'), KeyModifiers::NONE), None);
        assert!(km.keys_of(A::Quit).is_empty());
        assert_eq!(
            km.lookup(&ev(KeyCode::Char('t'), KeyModifiers::CONTROL)),
            Some(&Bound::Command("theme gruvbox".into()))
        );
        // La ayuda omite «salir» y muestra el comando.
        let help = km.help();
        assert!(help.iter().any(|g| g.title == "Comandos"));
        assert!(
            !help
                .iter()
                .flat_map(|g| &g.keys)
                .any(|(_, d)| d.starts_with("salir"))
        );
    }

    #[test]
    fn atajos_de_la_linea_de_estado() {
        let km = Keymap::default();
        assert_eq!(
            km.hints(true),
            "/ buscar · : comandos · ␣ pausa · n/p pista · a cola · s/r aleat./rep. · ? ayuda · q salir"
        );
        let (km, _) = Keymap::parse(
            "[keys]
quit = []
help = \"f1\"",
        );
        assert_eq!(km.hints(false), "/ buscar · : comandos · F1 ayuda");
    }

    #[test]
    fn una_tecla_de_comando_quita_la_accion() {
        let (km, _) = Keymap::parse("[commands]\nv = \"viz off\"");
        assert!(km.keys_of(A::CycleViz).is_empty());
    }

    #[test]
    fn avisos_sin_impedir_cargar() {
        let (km, warnings) = Keymap::parse("[keys]\nvolar = \"x\"\nnext = [\"hyper+n\", \"m\"]");
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(action(&km, KeyCode::Char('m'), KeyModifiers::NONE), Some(A::Next));
        let (km, warnings) = Keymap::parse("esto no es toml [");
        assert_eq!(warnings.len(), 1);
        assert_eq!(km, Keymap::default());
        let (_, warnings) = Keymap::parse("[otra]\na = 1");
        assert_eq!(warnings.len(), 1, "sección desconocida");
    }

    #[test]
    fn to_toml_ida_y_vuelta() {
        let (km, _) = Keymap::parse("[keys]\nnext = [\"ctrl+n\"]\n[commands]\n\"f2\" = \"viz wave\"");
        let (again, warnings) = Keymap::parse(&km.to_toml());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(again, km);
        let (def, warnings) = Keymap::parse(&Keymap::default().to_toml());
        assert!(warnings.is_empty());
        assert_eq!(def, Keymap::default());
    }
}

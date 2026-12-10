//! Cola de reproducción: lista de pistas, orden (aleatorio o no), posición, shuffle y repeat.
//!
//! `items` guarda las pistas y `order` es una permutación de sus índices: el orden en que
//! suenan. Todos los índices públicos (`get`, `jump`, `move_item`, `remove`…) son posiciones
//! en ese orden de reproducción, que es lo que muestra la interfaz. Sin shuffle `order` es la
//! identidad.

use std::fmt;
use std::str::FromStr;

use crate::model::{Track, TrackId};

/// Fallos seguidos al abrir pistas antes de rendirse (evita bucles con repeat).
pub const MAX_FAILURES: usize = 5;

/// Modo de repetición.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    /// Off → All → One → Off.
    pub fn cycle(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }
}

impl FromStr for Repeat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "no" => Ok(Repeat::Off),
            "all" | "todo" | "todas" => Ok(Repeat::All),
            "one" | "una" => Ok(Repeat::One),
            other => Err(format!(
                "modo de repetición desconocido: «{other}» (off, all, one)"
            )),
        }
    }
}

/// Cola de reproducción.
#[derive(Debug, Clone)]
pub struct Queue {
    items: Vec<Track>,
    order: Vec<usize>,
    /// Posición (en `order`) de la pista actual.
    pos: Option<usize>,
    /// Pista que sonaba y se quitó de la cola: sigue siendo la actual hasta avanzar, y `pos`
    /// apunta entonces a la anterior para que «siguiente» siga por donde iba.
    orphan: Option<Track>,
    shuffle: bool,
    repeat: Repeat,
    failures: usize,
    rng: fastrand::Rng,
}

impl Default for Queue {
    fn default() -> Self {
        Self::new()
    }
}

impl Queue {
    pub fn new() -> Self {
        Self::with_rng(fastrand::Rng::new())
    }

    /// Cola con una semilla fija (tests reproducibles).
    pub fn with_seed(seed: u64) -> Self {
        Self::with_rng(fastrand::Rng::with_seed(seed))
    }

    fn with_rng(rng: fastrand::Rng) -> Self {
        Self {
            items: Vec::new(),
            order: Vec::new(),
            pos: None,
            orphan: None,
            shuffle: false,
            repeat: Repeat::Off,
            failures: 0,
            rng,
        }
    }

    // ---- consulta ----

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Pista en la posición `i` del orden de reproducción.
    pub fn get(&self, i: usize) -> Option<&Track> {
        self.order.get(i).map(|&k| &self.items[k])
    }

    /// Pistas en orden de reproducción.
    pub fn iter(&self) -> impl Iterator<Item = &Track> + '_ {
        self.order.iter().map(|&k| &self.items[k])
    }

    /// Pistas en orden de reproducción, clonadas (guardar la cola como playlist…).
    pub fn tracks(&self) -> Vec<Track> {
        self.iter().cloned().collect()
    }

    pub fn current(&self) -> Option<&Track> {
        self.orphan
            .as_ref()
            .or_else(|| self.pos.and_then(|p| self.get(p)))
    }

    /// Posición de la pista actual en la cola (`None` si no hay o si se quitó de la cola).
    pub fn index(&self) -> Option<usize> {
        if self.orphan.is_some() { None } else { self.pos }
    }

    /// Posición hasta la que se ha reproducido (para atenuar lo ya escuchado).
    pub fn played_until(&self) -> Option<usize> {
        self.pos
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    // ---- contenido ----

    /// Sustituye la cola por `tracks` y salta a `start`. Con shuffle, `start` queda primera y
    /// el resto se baraja.
    pub fn replace(&mut self, tracks: Vec<Track>, start: usize) -> Option<&Track> {
        self.items = tracks;
        self.order = (0..self.items.len()).collect();
        self.orphan = None;
        self.failures = 0;
        self.pos = None;
        if start >= self.items.len() {
            return None;
        }
        if self.shuffle {
            self.shuffle_with_first(Some(start));
            self.pos = Some(0);
        } else {
            self.pos = Some(start);
        }
        self.current()
    }

    /// Sustituye la cola por `tracks` en orden aleatorio (aunque el shuffle esté apagado) y
    /// salta a la primera.
    pub fn replace_shuffled(&mut self, tracks: Vec<Track>) -> Option<&Track> {
        let first = if tracks.is_empty() {
            0
        } else {
            self.rng.usize(..tracks.len())
        };
        let shuffle = self.shuffle;
        self.shuffle = true;
        self.replace(tracks, first);
        self.shuffle = shuffle;
        if !shuffle {
            self.normalize();
        }
        self.current()
    }

    /// Añade pistas al final. Con shuffle se reparten al azar entre las que quedan por sonar.
    pub fn append(&mut self, tracks: Vec<Track>) {
        for t in tracks {
            let k = self.items.len();
            self.items.push(t);
            if self.shuffle {
                let from = self.pos.map_or(0, |p| p + 1);
                let at = self.rng.usize(from..=self.order.len());
                self.order.insert(at, k);
            } else {
                self.order.push(k);
            }
        }
    }

    /// Vacía la cola. La pista actual, si hay, sigue siéndolo hasta pasar a otra.
    pub fn clear(&mut self) {
        self.orphan = self.current().cloned();
        self.items.clear();
        self.order.clear();
        self.pos = None;
        self.failures = 0;
    }

    /// Sustituye todas las apariciones de la pista `old` por `new` (p. ej. una pista remota por
    /// su descarga), sin cambiar el orden ni la posición. Devuelve cuántas se sustituyeron.
    pub fn replace_track(&mut self, old: TrackId, new: &Track) -> usize {
        let mut n = 0;
        for t in self.items.iter_mut().chain(self.orphan.as_mut()) {
            if t.id == old {
                *t = new.clone();
                n += 1;
            }
        }
        n
    }

    /// Mueve la pista de la posición `from` a `to` (posiciones del orden de reproducción).
    /// La pista actual sigue siendo la misma.
    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        let n = self.order.len();
        if from >= n || to >= n || from == to {
            return false;
        }
        let k = self.order.remove(from);
        self.order.insert(to, k);
        if let Some(p) = self.pos {
            self.pos = Some(moved_index(p, from, to));
        }
        if !self.shuffle {
            self.normalize();
        }
        true
    }

    /// Quita la pista de la posición `i`. Si es la actual, sigue siéndolo (como «huérfana»)
    /// hasta pasar a otra.
    pub fn remove(&mut self, i: usize) -> Option<Track> {
        if i >= self.order.len() {
            return None;
        }
        let k = self.order.remove(i);
        let track = self.items.remove(k);
        for o in &mut self.order {
            if *o > k {
                *o -= 1;
            }
        }
        match self.pos {
            Some(p) if i < p => self.pos = Some(p - 1),
            Some(p) if i == p && self.orphan.is_none() => {
                self.orphan = Some(track.clone());
                self.pos = p.checked_sub(1);
            }
            _ => {}
        }
        Some(track)
    }

    // ---- movimiento ----

    /// Salta a la posición `i`. Si no existe, no se mueve.
    pub fn jump(&mut self, i: usize) -> Option<&Track> {
        if i < self.order.len() {
            self.pos = Some(i);
            self.orphan = None;
        }
        self.current()
    }

    /// Siguiente pista por decisión del usuario: con repeat (All u One) da la vuelta al llegar
    /// al final; sin repeat devuelve `None` y no se mueve.
    pub fn next_manual(&mut self) -> Option<&Track> {
        let wrap = self.repeat != Repeat::Off;
        self.step_forward(wrap)
    }

    /// La pista actual ha terminado: con repeat One se repite; con All da la vuelta al final
    /// (y si hay shuffle, vuelve a barajar).
    pub fn on_track_end(&mut self) -> Option<&Track> {
        match self.repeat {
            Repeat::One if self.orphan.is_none() && self.pos.is_some() => self.current(),
            Repeat::Off => self.step_forward(false),
            _ => self.step_forward(true),
        }
    }

    /// Pista anterior; `None` (sin moverse) si es la primera.
    pub fn back(&mut self) -> Option<&Track> {
        if self.orphan.is_some() {
            // `pos` ya apunta a la anterior de la que se quitó.
            self.pos?;
            self.orphan = None;
            return self.current();
        }
        let p = self.pos?.checked_sub(1)?;
        self.pos = Some(p);
        self.current()
    }

    fn step_forward(&mut self, wrap: bool) -> Option<&Track> {
        if self.order.is_empty() {
            return None;
        }
        let next = self.pos.map_or(0, |p| p + 1);
        if next < self.order.len() {
            self.pos = Some(next);
        } else if wrap {
            if self.shuffle && self.order.len() > 1 {
                // Nueva vuelta barajada, sin repetir seguida la última pista.
                let last = self.current_item();
                self.shuffle_with_first(None);
                if self.order[0] == last.unwrap_or(usize::MAX) {
                    let j = self.rng.usize(1..self.order.len());
                    self.order.swap(0, j);
                }
            }
            self.pos = Some(0);
        } else {
            return None;
        }
        self.orphan = None;
        self.current()
    }

    // ---- modos ----

    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
    }

    /// Activa o desactiva el shuffle. Al activarlo la pista actual queda la primera y el resto
    /// se baraja; al desactivarlo vuelve el orden original sin perder la pista actual.
    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffle {
            return;
        }
        self.shuffle = on;
        let cur = self.current_item();
        if on {
            self.shuffle_with_first(cur);
            self.pos = cur.map(|_| 0);
        } else {
            self.order = (0..self.items.len()).collect();
            self.pos = cur;
        }
    }

    // ---- fallos ----

    pub fn on_started(&mut self) {
        self.failures = 0;
    }

    /// Anota un fallo al abrir una pista; `false` si ya son demasiados seguidos.
    pub fn on_failed(&mut self) -> bool {
        self.failures += 1;
        self.failures < MAX_FAILURES
    }

    // ---- persistencia ----

    pub fn snapshot(&self) -> QueueState {
        QueueState {
            ids: self.items.iter().map(|t| t.id).collect(),
            order: self.order.clone(),
            pos: self.index(),
            shuffle: self.shuffle,
            repeat: self.repeat,
        }
    }

    /// Reconstruye la cola desde un estado guardado. `lookup` busca cada pista; las que ya no
    /// existen se descartan.
    pub fn restore(&mut self, state: &QueueState, mut lookup: impl FnMut(TrackId) -> Option<Track>) {
        self.clear();
        self.orphan = None;
        self.shuffle = state.shuffle;
        self.repeat = state.repeat;
        // Índice antiguo → nuevo.
        let mut map = vec![None; state.ids.len()];
        for (old, &id) in state.ids.iter().enumerate() {
            if let Some(t) = lookup(id) {
                map[old] = Some(self.items.len());
                self.items.push(t);
            }
        }
        let valid_order = state.order.len() == state.ids.len() && {
            let mut seen = vec![false; state.ids.len()];
            state
                .order
                .iter()
                .all(|&o| o < seen.len() && !std::mem::replace(&mut seen[o], true))
        };
        let old_order: Vec<usize> = if valid_order {
            state.order.clone()
        } else {
            (0..state.ids.len()).collect()
        };
        let cur_old = state.pos.and_then(|p| old_order.get(p).copied());
        for &o in &old_order {
            if let Some(k) = map[o] {
                if cur_old == Some(o) {
                    self.pos = Some(self.order.len());
                }
                self.order.push(k);
            }
        }
        if !self.shuffle {
            self.normalize();
        }
    }

    // ---- internos ----

    /// Índice en `items` de la pista actual.
    fn current_item(&self) -> Option<usize> {
        if self.orphan.is_some() {
            return None;
        }
        self.pos.and_then(|p| self.order.get(p).copied())
    }

    /// `order` = `first` (si hay) seguido del resto barajado (Fisher-Yates).
    fn shuffle_with_first(&mut self, first: Option<usize>) {
        let mut rest: Vec<usize> = (0..self.items.len()).filter(|&k| Some(k) != first).collect();
        self.rng.shuffle(&mut rest);
        self.order = first.into_iter().chain(rest).collect();
    }

    /// Reordena `items` según `order` y deja `order` como identidad (sin shuffle).
    fn normalize(&mut self) {
        let mut old: Vec<Option<Track>> = std::mem::take(&mut self.items).into_iter().map(Some).collect();
        self.items = self
            .order
            .iter()
            .map(|&k| old[k].take().expect("permutación"))
            .collect();
        self.order = (0..self.items.len()).collect();
    }
}

/// Nueva posición de `p` tras mover el elemento `from` a `to`.
fn moved_index(p: usize, from: usize, to: usize) -> usize {
    if p == from {
        to
    } else if from < p && p <= to {
        p - 1
    } else if to <= p && p < from {
        p + 1
    } else {
        p
    }
}

/// Estado guardable de la cola.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueueState {
    pub ids: Vec<TrackId>,
    pub order: Vec<usize>,
    pub pos: Option<usize>,
    pub shuffle: bool,
    pub repeat: Repeat,
}

/// Formato de texto compacto: `ids;order;pos;shuffle;repeat`, listas separadas por comas.
impl fmt::Display for QueueState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let join = |v: &mut dyn Iterator<Item = String>| v.collect::<Vec<_>>().join(",");
        write!(
            f,
            "{};{};{};{};{}",
            join(&mut self.ids.iter().map(|i| i.to_string())),
            join(&mut self.order.iter().map(|i| i.to_string())),
            self.pos.map(|p| p.to_string()).unwrap_or_default(),
            u8::from(self.shuffle),
            self.repeat.as_str()
        )
    }
}

impl FromStr for QueueState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        fn list<T: FromStr>(s: &str) -> Result<Vec<T>, String> {
            s.split(',')
                .filter(|x| !x.is_empty())
                .map(|x| x.parse().map_err(|_| format!("número no válido: {x}")))
                .collect()
        }
        let parts: Vec<&str> = s.split(';').collect();
        let [ids, order, pos, shuffle, repeat] = parts[..] else {
            return Err("estado de la cola mal formado".into());
        };
        Ok(Self {
            ids: list(ids)?,
            order: list(order)?,
            pos: if pos.is_empty() {
                None
            } else {
                Some(pos.parse().map_err(|_| format!("posición no válida: {pos}"))?)
            },
            shuffle: shuffle == "1",
            repeat: repeat.parse()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TrackMeta;

    fn tracks(n: i64) -> Vec<Track> {
        (1..=n)
            .map(|id| Track {
                id,
                path: Some(format!("/m/{id}.flac").into()),
                uri: None,
                source: "local".into(),
                meta: TrackMeta::default(),
                added_at: 0,
            })
            .collect()
    }

    fn ids(q: &Queue) -> Vec<i64> {
        q.iter().map(|t| t.id).collect()
    }

    fn cur(q: &Queue) -> Option<i64> {
        q.current().map(|t| t.id)
    }

    fn sorted(mut v: Vec<i64>) -> Vec<i64> {
        v.sort();
        v
    }

    #[test]
    fn sustituir_una_pista_conserva_orden_y_posicion() {
        let mut q = Queue::with_seed(7);
        let mut t = tracks(3);
        t.push(t[1].clone()); // la 2 está dos veces
        q.replace(t, 1);
        q.set_shuffle(true);
        let before = ids(&q);
        let pos = q.index();
        let mut new = tracks(1).remove(0);
        new.id = 20;
        assert_eq!(q.replace_track(2, &new), 2);
        let expected: Vec<_> = before.iter().map(|&i| if i == 2 { 20 } else { i }).collect();
        assert_eq!(ids(&q), expected);
        assert_eq!(q.index(), pos);
        assert_eq!(cur(&q), Some(20));
        assert_eq!(q.replace_track(99, &new), 0);
    }

    #[test]
    fn sin_shuffle_avanza_en_orden_y_se_para_al_final() {
        let mut q = Queue::with_seed(1);
        assert_eq!(q.replace(tracks(3), 1).map(|t| t.id), Some(2));
        assert_eq!(q.next_manual().map(|t| t.id), Some(3));
        assert!(q.next_manual().is_none());
        assert_eq!(cur(&q), Some(3));
        assert!(q.on_track_end().is_none());
        assert_eq!(q.back().map(|t| t.id), Some(2));
        assert_eq!(q.back().map(|t| t.id), Some(1));
        assert!(q.back().is_none());
        assert_eq!(cur(&q), Some(1));
    }

    #[test]
    fn repeat_all_da_la_vuelta_y_one_repite() {
        let mut q = Queue::with_seed(1);
        q.replace(tracks(2), 1);
        q.set_repeat(Repeat::All);
        assert_eq!(q.on_track_end().map(|t| t.id), Some(1));
        q.set_repeat(Repeat::One);
        assert_eq!(q.on_track_end().map(|t| t.id), Some(1));
        assert_eq!(q.on_track_end().map(|t| t.id), Some(1));
        // «Siguiente» a mano sí avanza con repeat One, y da la vuelta.
        assert_eq!(q.next_manual().map(|t| t.id), Some(2));
        assert_eq!(q.next_manual().map(|t| t.id), Some(1));
    }

    #[test]
    fn shuffle_conserva_la_actual_primera_y_todas_las_pistas() {
        for seed in 0..20 {
            let mut q = Queue::with_seed(seed);
            q.replace(tracks(10), 4);
            q.set_shuffle(true);
            assert_eq!(q.index(), Some(0));
            assert_eq!(cur(&q), Some(5));
            assert_eq!(sorted(ids(&q)), (1..=10).collect::<Vec<_>>());
            // Al quitarlo vuelve el orden original sin perder la pista actual.
            q.next_manual();
            let playing = cur(&q).unwrap();
            q.set_shuffle(false);
            assert_eq!(ids(&q), (1..=10).collect::<Vec<_>>());
            assert_eq!(cur(&q), Some(playing));
            assert_eq!(q.index(), Some(playing as usize - 1));
        }
    }

    #[test]
    fn replace_con_shuffle_empieza_por_la_elegida() {
        let mut q = Queue::with_seed(3);
        q.set_shuffle(true);
        assert_eq!(q.replace(tracks(6), 2).map(|t| t.id), Some(3));
        assert_eq!(q.index(), Some(0));
        assert_eq!(sorted(ids(&q)), (1..=6).collect::<Vec<_>>());
    }

    #[test]
    fn replace_shuffled_baraja_sin_activar_el_shuffle() {
        let mut q = Queue::with_seed(9);
        q.replace_shuffled(tracks(8));
        assert!(!q.shuffle());
        assert_eq!(q.index(), Some(0));
        assert_eq!(sorted(ids(&q)), (1..=8).collect::<Vec<_>>());
        assert_ne!(ids(&q), (1..=8).collect::<Vec<_>>());
    }

    #[test]
    fn repeat_all_con_shuffle_vuelve_a_barajar() {
        let mut q = Queue::with_seed(5);
        q.set_shuffle(true);
        q.set_repeat(Repeat::All);
        q.replace(tracks(6), 0);
        let first_round = ids(&q);
        for _ in 0..5 {
            q.on_track_end();
        }
        let last = cur(&q);
        q.on_track_end();
        assert_eq!(q.index(), Some(0));
        assert_ne!(cur(&q), last, "no repite seguida la última pista");
        assert_eq!(sorted(ids(&q)), (1..=6).collect::<Vec<_>>());
        let _ = first_round;
    }

    #[test]
    fn append_con_shuffle_solo_toca_lo_pendiente() {
        let mut q = Queue::with_seed(2);
        q.set_shuffle(true);
        q.replace(tracks(4), 0);
        q.next_manual();
        let played: Vec<i64> = ids(&q)[..2].to_vec();
        let mut more = tracks(8);
        more.drain(..4);
        q.append(more);
        assert_eq!(&ids(&q)[..2], &played[..]);
        assert_eq!(q.index(), Some(1));
        assert_eq!(sorted(ids(&q)), (1..=8).collect::<Vec<_>>());
    }

    #[test]
    fn mover_mantiene_la_pista_actual() {
        let mut q = Queue::with_seed(1);
        q.replace(tracks(5), 2); // actual: 3
        assert!(q.move_item(0, 4));
        assert_eq!(ids(&q), [2, 3, 4, 5, 1]);
        assert_eq!((q.index(), cur(&q)), (Some(1), Some(3)));
        assert!(q.move_item(1, 3));
        assert_eq!(ids(&q), [2, 4, 5, 3, 1]);
        assert_eq!((q.index(), cur(&q)), (Some(3), Some(3)));
        assert!(!q.move_item(0, 9));
        // Con shuffle mueve en el orden de reproducción y al quitarlo vuelve el original.
        q.set_shuffle(true);
        let before = ids(&q);
        q.move_item(0, 2);
        let mut expected = before.clone();
        let x = expected.remove(0);
        expected.insert(2, x);
        assert_eq!(ids(&q), expected);
        assert_eq!(cur(&q), Some(3));
        q.set_shuffle(false);
        assert_eq!(ids(&q), [2, 4, 5, 3, 1]);
    }

    #[test]
    fn quitar_pistas() {
        let mut q = Queue::with_seed(1);
        q.replace(tracks(5), 2); // actual: 3
        assert_eq!(q.remove(0).map(|t| t.id), Some(1));
        assert_eq!((q.index(), cur(&q)), (Some(1), Some(3)));
        // Quitar la actual: sigue siéndolo hasta avanzar, y «siguiente» va a la que venía.
        assert_eq!(q.remove(1).map(|t| t.id), Some(3));
        assert_eq!((q.index(), cur(&q)), (None, Some(3)));
        assert_eq!(ids(&q), [2, 4, 5]);
        assert_eq!(q.next_manual().map(|t| t.id), Some(4));
        assert_eq!(q.index(), Some(1));
        // Con la huérfana, «anterior» vuelve a la de antes.
        q.remove(1);
        assert_eq!(q.back().map(|t| t.id), Some(2));
    }

    #[test]
    fn tope_de_fallos() {
        let mut q = Queue::default();
        for _ in 1..MAX_FAILURES {
            assert!(q.on_failed());
        }
        assert!(!q.on_failed());
        q.on_started();
        assert!(q.on_failed());
    }

    #[test]
    fn guardar_y_restaurar() {
        let mut q = Queue::with_seed(4);
        q.set_repeat(Repeat::One);
        q.set_shuffle(true);
        q.replace(tracks(5), 1);
        q.next_manual();
        let state = q.snapshot();
        let text = state.to_string();
        let parsed: QueueState = text.parse().unwrap();
        assert_eq!(parsed, state);

        // Desaparece la pista 1 (y quizá cambia de posición la actual).
        let all = tracks(5);
        let mut r = Queue::with_seed(0);
        r.restore(&parsed, |id| (id != 1).then(|| all[id as usize - 1].clone()));
        assert!(r.shuffle());
        assert_eq!(r.repeat(), Repeat::One);
        let expected: Vec<i64> = ids(&q).into_iter().filter(|&i| i != 1).collect();
        assert_eq!(ids(&r), expected);
        if cur(&q) != Some(1) {
            assert_eq!(cur(&r), cur(&q));
        }

        // Sin shuffle y con un orden corrupto, se usa el de las pistas.
        let bad = QueueState {
            ids: vec![1, 2, 3],
            order: vec![0, 0, 1],
            pos: Some(2),
            shuffle: false,
            repeat: Repeat::Off,
        };
        r.restore(&bad, |id| Some(all[id as usize - 1].clone()));
        assert_eq!((ids(&r), cur(&r)), (vec![1, 2, 3], Some(3)));
        assert!("basura".parse::<QueueState>().is_err());
        assert_eq!(";;;0;off".parse::<QueueState>().unwrap(), QueueState::default());
    }
}

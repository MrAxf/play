//! Ejecución de una [`Query`]: los filtros se traducen a SQL y el término libre se aplica
//! después con `nucleo` sobre los candidatos, ordenando por puntuación.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rusqlite::types::Value;

use super::parse::{Field, Filter, FilterOp, Query};
use crate::db::Library;
use crate::error::Result;
use crate::model::Track;
use crate::text::fold;

pub(crate) fn execute(lib: &Library, q: &Query) -> Result<Vec<Track>> {
    let mut conds = Vec::new();
    let mut params = Vec::new();
    for f in &q.filters {
        conds.push(filter_sql(f, &mut params));
    }
    let cond = if conds.is_empty() {
        "1".to_owned()
    } else {
        conds.join(" AND ")
    };
    let tracks = lib.tracks_where(&cond, rusqlite::params_from_iter(params))?;
    Ok(if q.free.trim().is_empty() {
        tracks
    } else {
        fuzzy_rank(tracks, &q.free)
    })
}

/// Condición SQL de un filtro; añade sus parámetros a `params`.
fn filter_sql(f: &Filter, params: &mut Vec<Value>) -> String {
    let cond = match &f.op {
        FilterOp::Contains(text) => {
            let cols: &[&str] = match f.field {
                // Un artista también aparece como artista del álbum (recopilatorios, colaboraciones).
                Field::Artist => &["artist", "album_artist"],
                Field::AlbumArtist => &["COALESCE(album_artist, artist)"],
                Field::Album => &["album"],
                Field::Title => &["title"],
                Field::Genre => &["genre"],
                Field::Path => &["path"],
                Field::Year => unreachable!("el parser da YearRange para year"),
            };
            params.push(Value::Text(format!("%{}%", escape_like(&fold(text)))));
            let n = params.len();
            let parts: Vec<_> = cols
                .iter()
                .map(|c| format!("fold({c}) LIKE ?{n} ESCAPE '\\'"))
                .collect();
            format!("({})", parts.join(" OR "))
        }
        FilterOp::YearRange(from, to) => {
            let mut parts = vec!["year IS NOT NULL".to_owned()];
            for (bound, op) in [(from, ">="), (to, "<=")] {
                if let Some(y) = bound {
                    params.push(Value::Integer(i64::from(*y)));
                    parts.push(format!("year {op} ?{}", params.len()));
                }
            }
            format!("({})", parts.join(" AND "))
        }
    };
    if f.negated {
        // COALESCE: las pistas sin ese campo (NULL) no cumplen el filtro, así que sí cumplen
        // su negación.
        format!("NOT COALESCE({cond}, 0)")
    } else {
        cond
    }
}

/// Escapa los comodines de `LIKE` (`%`, `_`) y el propio carácter de escape.
fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Texto sobre el que se aplica la búsqueda difusa.
fn haystack(t: &Track) -> String {
    let m = &t.meta;
    let mut s = t.display_title();
    for part in [&m.artist, &m.album, &m.album_artist].into_iter().flatten() {
        s.push(' ');
        s.push_str(part);
    }
    fold(&s)
}

/// En modo difuso, fracción de la mejor puntuación por debajo de la cual se descarta un
/// resultado (son coincidencias de letras sueltas dispersas por el texto).
const FUZZY_CUTOFF: f64 = 0.75;

/// Filtra y ordena por el término libre `free`:
///
/// - Si hay pistas que contienen literalmente todas las palabras (sin acentos ni mayúsculas),
///   solo se devuelven esas.
/// - Si no hay ninguna (una errata, letras salteadas…), se usan las coincidencias difusas que
///   puntúan al menos [`FUZZY_CUTOFF`] de la mejor.
///
/// En ambos casos se ordena por la puntuación de nucleo (descendente); a igual puntuación se
/// mantiene el orden de entrada. Se admite la sintaxis de nucleo (`!palabra`, `^inicio`…).
fn fuzzy_rank(tracks: Vec<Track>, free: &str) -> Vec<Track> {
    let free = fold(free);
    // Normalizamos nosotros con `fold` (igual que en SQL), así que nucleo no normaliza.
    let pattern = Pattern::parse(&free, CaseMatching::Ignore, Normalization::Never);
    // Palabras normales (sin la sintaxis especial de nucleo) para la comprobación literal.
    let words: Vec<&str> = free
        .split_whitespace()
        .filter(|w| !w.starts_with(['!', '^', '\'']) && !w.ends_with('$'))
        .collect();
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();

    let mut exact = Vec::new();
    let mut fuzzy = Vec::new();
    for t in tracks {
        let hay = haystack(&t);
        let Some(score) = pattern.score(Utf32Str::new(&hay, &mut buf), &mut matcher) else {
            continue;
        };
        if words.iter().all(|w| hay.contains(w)) {
            exact.push((score, t));
        } else {
            fuzzy.push((score, t));
        }
    }

    let mut chosen = if exact.is_empty() {
        let best = fuzzy.iter().map(|(s, _)| *s).max().unwrap_or(0);
        let min = (f64::from(best) * FUZZY_CUTOFF).ceil() as u32;
        fuzzy.retain(|(s, _)| *s >= min);
        fuzzy
    } else {
        exact
    };
    chosen.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    chosen.into_iter().map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::db::Library;
    use crate::model::{NewTrack, TrackMeta};

    struct T {
        path: &'static str,
        title: &'static str,
        artist: &'static str,
        album: &'static str,
        genre: Option<&'static str>,
        year: Option<i32>,
        no: u32,
    }

    const T0: T = T {
        path: "/m/x.flac",
        title: "",
        artist: "",
        album: "",
        genre: None,
        year: None,
        no: 1,
    };

    fn library() -> Library {
        let data = [
            T {
                path: "/m/queen/anato/01.flac",
                title: "Death on Two Legs",
                artist: "Queen",
                album: "A Night at the Opera",
                genre: Some("Rock"),
                year: Some(1975),
                no: 1,
            },
            T {
                path: "/m/queen/anato/11.flac",
                title: "Bohemian Rhapsody",
                artist: "Queen",
                album: "A Night at the Opera",
                genre: Some("Rock"),
                year: Some(1975),
                no: 11,
            },
            T {
                path: "/m/queen/jazz/01.flac",
                title: "Mustapha",
                artist: "Queen",
                album: "Jazz",
                genre: Some("Rock"),
                year: Some(1978),
                no: 1,
            },
            T {
                path: "/m/bjork/debut/01.mp3",
                title: "Human Behaviour",
                artist: "Björk",
                album: "Debut",
                genre: Some("Electrónica"),
                year: Some(1993),
                no: 1,
            },
            T {
                path: "/m/raros/100%_puro.ogg",
                title: "Canción 100% pura",
                artist: "Los Raros",
                album: "Sin_Nombre",
                genre: Some("Pop"),
                year: None,
                no: 1,
            },
            T {
                path: "/m/suelta.wav",
                ..T0
            },
        ];
        let tracks: Vec<_> = data
            .iter()
            .map(|t| {
                let s = |v: &str| (!v.is_empty()).then(|| v.to_owned());
                NewTrack {
                    path: t.path.into(),
                    mtime: 0,
                    size: 0,
                    meta: TrackMeta {
                        title: s(t.title),
                        artist: s(t.artist),
                        album: s(t.album),
                        genre: t.genre.map(Into::into),
                        year: t.year,
                        track_no: Some(t.no),
                        duration: Some(Duration::from_secs(180)),
                        ..Default::default()
                    },
                }
            })
            .collect();
        let mut lib = Library::open_in_memory().unwrap();
        lib.upsert_tracks(&tracks).unwrap();
        lib
    }

    fn titles(lib: &Library, q: &str) -> Vec<String> {
        lib.search(q)
            .unwrap_or_else(|e| panic!("{q}: {e}"))
            .iter()
            .map(|t| t.display_title())
            .collect()
    }

    #[test]
    fn sin_consulta_devuelve_todo_en_orden() {
        let lib = library();
        assert_eq!(
            titles(&lib, ""),
            [
                "suelta",
                "Human Behaviour",
                "Canción 100% pura",
                "Death on Two Legs",
                "Bohemian Rhapsody",
                "Mustapha"
            ]
        );
    }

    #[test]
    fn filtros_por_campo() {
        let lib = library();
        assert_eq!(titles(&lib, "artist:queen album:jazz"), ["Mustapha"]);
        assert_eq!(titles(&lib, "t:rhapsody"), ["Bohemian Rhapsody"]);
        assert_eq!(titles(&lib, "genre:pop"), ["Canción 100% pura"]);
        assert_eq!(titles(&lib, "aa:raros"), ["Canción 100% pura"]);
        assert_eq!(titles(&lib, "path:debut"), ["Human Behaviour"]);
        assert_eq!(titles(&lib, "album:\"night at\"").len(), 2);
        assert!(titles(&lib, "artist:queen genre:pop").is_empty());
    }

    #[test]
    fn sin_acentos_ni_mayusculas() {
        let lib = library();
        assert_eq!(titles(&lib, "artist:BJORK"), ["Human Behaviour"]);
        assert_eq!(titles(&lib, "artist:björk"), ["Human Behaviour"]);
        assert_eq!(titles(&lib, "genre:electronica"), ["Human Behaviour"]);
        assert_eq!(titles(&lib, "title:CANCION"), ["Canción 100% pura"]);
    }

    #[test]
    fn rangos_de_anios() {
        let lib = library();
        assert_eq!(titles(&lib, "year:1975").len(), 2);
        assert_eq!(titles(&lib, "year:1976..1993"), ["Human Behaviour", "Mustapha"]);
        assert_eq!(titles(&lib, "year:1990..").len(), 1);
        assert_eq!(titles(&lib, "year:..1977").len(), 2);
    }

    #[test]
    fn negacion_incluye_los_que_no_tienen_el_campo() {
        let lib = library();
        // Los que no tienen género (la pista suelta) cumplen «-genre:rock».
        assert_eq!(
            titles(&lib, "-genre:rock"),
            ["suelta", "Human Behaviour", "Canción 100% pura"]
        );
        // Los que no tienen año cumplen «-year:..1980».
        assert_eq!(
            titles(&lib, "-year:..1980"),
            ["suelta", "Human Behaviour", "Canción 100% pura"]
        );
    }

    #[test]
    fn comodines_de_like_son_literales() {
        let lib = library();
        assert_eq!(titles(&lib, "title:100%"), ["Canción 100% pura"]);
        // Con «_» como comodín, «a_n» casaría con «A Night…».
        assert!(titles(&lib, "album:a_n").is_empty());
        assert_eq!(titles(&lib, "album:n_nombre"), ["Canción 100% pura"]);
        assert_eq!(titles(&lib, "title:%").len(), 1);
        assert!(titles(&lib, "title:_").is_empty());
    }

    #[test]
    fn busqueda_difusa_ordena_por_relevancia() {
        let lib = library();
        let r = titles(&lib, "bohemian");
        assert_eq!(r, ["Bohemian Rhapsody"]);

        // Tolera letras intermedias y ordena: la coincidencia exacta en el título va primero.
        let r = titles(&lib, "bhmn rhps");
        assert_eq!(r.first().map(String::as_str), Some("Bohemian Rhapsody"));

        // Busca también en artista y álbum, sin acentos.
        assert_eq!(titles(&lib, "bjork debut"), ["Human Behaviour"]);
        assert_eq!(
            titles(&lib, "cancion").first().map(String::as_str),
            Some("Canción 100% pura")
        );

        // Se combina con los filtros.
        assert_eq!(titles(&lib, "queen year:1978 must"), ["Mustapha"]);
        assert!(titles(&lib, "zzzz").is_empty());

        // Si alguna pista contiene la palabra tal cual, no salen coincidencias de letras sueltas
        // («legs» también casaría letra a letra con otras pistas).
        assert_eq!(titles(&lib, "legs"), ["Death on Two Legs"]);
        assert_eq!(
            titles(&lib, "queen opera"),
            ["Death on Two Legs", "Bohemian Rhapsody"]
        );

        // Con una errata no hay coincidencia literal y se usa la difusa.
        assert_eq!(titles(&lib, "mustpha"), ["Mustapha"]);

        // Sintaxis de nucleo: «!» excluye.
        assert_eq!(titles(&lib, "queen !jazz").len(), 2);

        // La pista sin tags se encuentra por el nombre del fichero.
        assert_eq!(titles(&lib, "suelta"), ["suelta"]);
    }

    #[test]
    fn consulta_invalida_da_error() {
        let lib = library();
        assert!(matches!(
            lib.search("autor:x"),
            Err(crate::error::CoreError::Query(_))
        ));
    }
}

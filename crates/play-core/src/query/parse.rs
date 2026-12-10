//! Parser de la sintaxis de búsqueda:
//!
//! ```text
//! artist:queen album:"a night" year:1975..1980 -genre:pop bohemian
//! ```
//!
//! - `campo:valor` filtra por un campo (subcadena sin distinguir mayúsculas ni acentos).
//! - Los valores con espacios van entre comillas dobles (`\"` y `\\` para escapar).
//! - `year` admite `1975`, `1975..1980`, `..1980` y `1975..`.
//! - Un `-` delante del campo niega el filtro.
//! - Las demás palabras forman el término libre, que se busca de forma difusa.

use std::fmt;

/// Campo filtrable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Artist,
    AlbumArtist,
    Album,
    Title,
    Genre,
    Year,
    Path,
}

impl Field {
    /// Nombres y alias admitidos.
    pub const NAMES: &[(&str, Field)] = &[
        ("artist", Field::Artist),
        ("a", Field::Artist),
        ("albumartist", Field::AlbumArtist),
        ("aa", Field::AlbumArtist),
        ("album", Field::Album),
        ("al", Field::Album),
        ("title", Field::Title),
        ("t", Field::Title),
        ("genre", Field::Genre),
        ("g", Field::Genre),
        ("year", Field::Year),
        ("y", Field::Year),
        ("path", Field::Path),
        ("p", Field::Path),
    ];

    fn from_name(name: &str) -> Option<Field> {
        let lower = name.to_ascii_lowercase();
        Self::NAMES.iter().find(|(n, _)| *n == lower).map(|&(_, f)| f)
    }
}

/// Condición de un filtro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterOp {
    /// El campo contiene el texto.
    Contains(String),
    /// El año está en el rango (extremos incluidos; `None` = abierto).
    YearRange(Option<i32>, Option<i32>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub field: Field,
    pub op: FilterOp,
    pub negated: bool,
}

/// Consulta analizada.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Filtros, que se combinan con AND.
    pub filters: Vec<Filter>,
    /// Término libre (palabras sueltas separadas por un espacio); vacío si no hay.
    pub free: String,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty() && self.free.is_empty()
    }
}

/// Error de sintaxis, con la posición (en caracteres, desde 0) donde se detectó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub pos: usize,
    pub msg: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (columna {})", self.msg, self.pos + 1)
    }
}

impl std::error::Error for ParseError {}

/// Analiza una consulta.
pub fn parse(input: &str) -> Result<Query, ParseError> {
    Parser {
        chars: input.chars().collect(),
        pos: 0,
    }
    .run()
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn err<T>(&self, pos: usize, msg: impl Into<String>) -> Result<T, ParseError> {
        Err(ParseError { pos, msg: msg.into() })
    }

    fn run(mut self) -> Result<Query, ParseError> {
        let mut query = Query::default();
        let mut free = Vec::new();
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.pos += 1;
            }
            let Some(c) = self.peek() else { break };
            if let Some((field, negated, name_start)) = self.try_field_prefix()? {
                query.filters.push(self.filter_value(field, negated, name_start)?);
            } else if c == '"' {
                let start = self.pos;
                let text = self.quoted(start)?;
                free.extend(text.split_whitespace().map(str::to_owned));
            } else {
                free.push(self.bare());
            }
        }
        query.free = free.join(" ");
        Ok(query)
    }

    /// Si en la posición actual hay `[-]nombre:`, lo consume y devuelve el campo. Si hay
    /// `nombre:` con un nombre que no es un campo, es un error (para avisar de erratas).
    fn try_field_prefix(&mut self) -> Result<Option<(Field, bool, usize)>, ParseError> {
        let start = self.pos;
        let negated = self.peek() == Some('-');
        let name_start = start + usize::from(negated);
        let mut end = name_start;
        while self
            .chars
            .get(end)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')
        {
            end += 1;
        }
        if end == name_start || self.chars.get(end) != Some(&':') {
            return Ok(None);
        }
        let name: String = self.chars[name_start..end].iter().collect();
        let Some(field) = Field::from_name(&name) else {
            return self.err(
                name_start,
                format!("campo desconocido «{name}» (para buscar texto con «:», ponlo entre comillas)"),
            );
        };
        self.pos = end + 1;
        Ok(Some((field, negated, name_start)))
    }

    fn filter_value(&mut self, field: Field, negated: bool, name_start: usize) -> Result<Filter, ParseError> {
        let value_start = self.pos;
        let value = match self.peek() {
            Some('"') => self.quoted(value_start)?,
            Some(c) if !c.is_whitespace() => self.bare(),
            _ => {
                let name: String = self.chars[name_start..value_start - 1].iter().collect();
                return self.err(value_start, format!("falta el valor de «{name}:»"));
            }
        };
        let op = if field == Field::Year {
            year_range(&value).map_err(|msg| ParseError {
                pos: value_start,
                msg,
            })?
        } else if value.trim().is_empty() {
            return self.err(value_start, "el valor está vacío");
        } else {
            FilterOp::Contains(value)
        };
        Ok(Filter { field, op, negated })
    }

    /// Palabra hasta el siguiente espacio.
    fn bare(&mut self) -> String {
        let start = self.pos;
        while self.peek().is_some_and(|c| !c.is_whitespace()) {
            self.pos += 1;
        }
        self.chars[start..self.pos].iter().collect()
    }

    /// Texto entre comillas dobles; `\"` y `\\` son escapes, cualquier otra `\` es literal.
    fn quoted(&mut self, start: usize) -> Result<String, ParseError> {
        self.pos += 1; // comilla de apertura
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return self.err(start, "comilla sin cerrar"),
                Some('"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some('\\') if matches!(self.chars.get(self.pos + 1), Some('"' | '\\')) => {
                    out.push(self.chars[self.pos + 1]);
                    self.pos += 2;
                }
                Some(c) => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }
}

fn year_range(value: &str) -> Result<FilterOp, String> {
    let parse_year = |s: &str| -> Result<Option<i32>, String> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(None);
        }
        s.parse()
            .map(Some)
            .map_err(|_| format!("«{s}» no es un año válido"))
    };
    let (from, to) = match value.split_once("..") {
        Some((a, b)) => (parse_year(a)?, parse_year(b)?),
        None => {
            let y = parse_year(value)?;
            (y, y)
        }
    };
    match (from, to) {
        (None, None) => Err("falta el año (p. ej. year:1975 o year:1970..1979)".into()),
        (Some(a), Some(b)) if a > b => Err(format!("el rango de años {a}..{b} está al revés")),
        _ => Ok(FilterOp::YearRange(from, to)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains(field: Field, v: &str) -> Filter {
        Filter {
            field,
            op: FilterOp::Contains(v.into()),
            negated: false,
        }
    }

    fn years(from: Option<i32>, to: Option<i32>) -> Filter {
        Filter {
            field: Field::Year,
            op: FilterOp::YearRange(from, to),
            negated: false,
        }
    }

    #[test]
    fn vacia() {
        assert!(parse("").unwrap().is_empty());
        assert!(parse("   ").unwrap().is_empty());
    }

    #[test]
    fn solo_texto_libre() {
        let q = parse("  bohemian   rhapsody ").unwrap();
        assert!(q.filters.is_empty());
        assert_eq!(q.free, "bohemian rhapsody");
    }

    #[test]
    fn campos_y_alias() {
        let q = parse("artist:queen a:may aa:varios al:jazz t:bicycle g:rock p:/musica TITLE:x").unwrap();
        assert_eq!(
            q.filters,
            [
                contains(Field::Artist, "queen"),
                contains(Field::Artist, "may"),
                contains(Field::AlbumArtist, "varios"),
                contains(Field::Album, "jazz"),
                contains(Field::Title, "bicycle"),
                contains(Field::Genre, "rock"),
                contains(Field::Path, "/musica"),
                contains(Field::Title, "x"),
            ]
        );
        assert_eq!(q.free, "");
    }

    #[test]
    fn ejemplo_completo() {
        let q = parse(r#"artist:queen album:"a night" year:1975..1980 genre:rock bohemian"#).unwrap();
        assert_eq!(
            q.filters,
            [
                contains(Field::Artist, "queen"),
                contains(Field::Album, "a night"),
                years(Some(1975), Some(1980)),
                contains(Field::Genre, "rock"),
            ]
        );
        assert_eq!(q.free, "bohemian");
    }

    #[test]
    fn comillas_y_escapes() {
        let q = parse(r#"title:"di \"hola\" \\ ya" path:"C:\Música\x""#).unwrap();
        assert_eq!(
            q.filters,
            [
                contains(Field::Title, r#"di "hola" \ ya"#),
                contains(Field::Path, r"C:\Música\x"),
            ]
        );
    }

    #[test]
    fn ruta_de_windows_sin_comillas() {
        let q = parse(r"path:D:\musica\rock").unwrap();
        assert_eq!(q.filters, [contains(Field::Path, r"D:\musica\rock")]);
    }

    #[test]
    fn texto_libre_entre_comillas_y_con_dos_puntos() {
        let q = parse(r#""re:zero" otra"#).unwrap();
        assert!(q.filters.is_empty());
        assert_eq!(q.free, "re:zero otra");
    }

    #[test]
    fn rangos_de_anios() {
        let f = |s: &str| parse(s).unwrap().filters.remove(0);
        assert_eq!(f("year:1975"), years(Some(1975), Some(1975)));
        assert_eq!(f("y:1970..1979"), years(Some(1970), Some(1979)));
        assert_eq!(f("year:..1980"), years(None, Some(1980)));
        assert_eq!(f("year:1990.."), years(Some(1990), None));
        assert_eq!(f("year:1975..1975"), years(Some(1975), Some(1975)));
    }

    #[test]
    fn negacion() {
        let q = parse("-genre:pop -year:..1990 -guion").unwrap();
        assert_eq!(
            q.filters,
            [
                Filter {
                    negated: true,
                    ..contains(Field::Genre, "pop")
                },
                Filter {
                    negated: true,
                    ..years(None, Some(1990))
                },
            ]
        );
        // Un guion que no precede a un campo es texto libre.
        assert_eq!(q.free, "-guion");
    }

    #[test]
    fn texto_libre_mezclado() {
        let q = parse("we will genre:rock rock you").unwrap();
        assert_eq!(q.filters, [contains(Field::Genre, "rock")]);
        assert_eq!(q.free, "we will rock you");
    }

    #[test]
    fn errores_con_posicion() {
        let e = parse("queen artst:x").unwrap_err();
        assert_eq!(e.pos, 6);
        assert!(e.msg.contains("artst"), "{e}");

        let e = parse(r#"album:"sin cerrar"#).unwrap_err();
        assert_eq!(e.pos, 6);
        assert!(e.msg.contains("comilla"));

        let e = parse("year:19x5").unwrap_err();
        assert_eq!(e.pos, 5);
        assert!(e.msg.contains("19x5"));

        let e = parse("year:1990..1980").unwrap_err();
        assert!(e.msg.contains("al revés"));

        assert!(parse("year:..").is_err());
        assert!(parse("artist: queen").unwrap_err().msg.contains("falta el valor"));
        assert!(parse("artist:").is_err());
        assert!(parse(r#"artist:"  ""#).is_err());

        // La posición se cuenta en caracteres, no en bytes.
        let e = parse("canción gnero:x").unwrap_err();
        assert_eq!(e.pos, 8);
        assert_eq!(e.to_string(), format!("{} (columna 9)", e.msg));
    }
}

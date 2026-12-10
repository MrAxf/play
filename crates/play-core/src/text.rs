//! Normalización de texto para búsquedas: sin mayúsculas ni diacríticos.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Pasa a minúsculas y quita acentos y diacríticos: «Björk» → «bjork», «Canción» → «cancion».
/// Algunas letras sin descomposición canónica (ø, ł, æ, ß…) se transliteran a mano.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.nfd() {
        if is_combining_mark(c) {
            continue;
        }
        match c {
            'ø' | 'Ø' => out.push('o'),
            'ł' | 'Ł' => out.push('l'),
            'đ' | 'Đ' | 'ð' | 'Ð' => out.push('d'),
            'æ' | 'Æ' => out.push_str("ae"),
            'œ' | 'Œ' => out.push_str("oe"),
            'ß' => out.push_str("ss"),
            'þ' | 'Þ' => out.push_str("th"),
            'ı' => out.push('i'),
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::fold;

    #[test]
    fn quita_acentos_y_mayusculas() {
        assert_eq!(fold("Björk"), "bjork");
        assert_eq!(fold("CANCIÓN de Añoranza"), "cancion de anoranza");
        assert_eq!(fold("Motörhead"), "motorhead");
        assert_eq!(fold("Sigur Rós"), "sigur ros");
        assert_eq!(fold("Mø"), "mo");
        assert_eq!(fold("Straße"), "strasse");
        assert_eq!(fold("Ünïcödé"), "unicode");
    }

    #[test]
    fn deja_lo_demas_igual() {
        assert_eq!(fold("abc 123 _%"), "abc 123 _%");
        assert_eq!(fold("日本語"), "日本語");
    }
}

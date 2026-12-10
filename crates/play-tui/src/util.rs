//! Utilidades de formato compartidas por la CLI y la TUI.

use std::time::Duration;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Recorta a `width` columnas de terminal (con «…») sin partir caracteres.
pub fn truncate(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width - 1 {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

/// Recorta y rellena con espacios hasta `width` columnas.
pub fn pad(s: &str, width: usize) -> String {
    let s = truncate(s, width);
    let n = s.width();
    format!("{s}{}", " ".repeat(width.saturating_sub(n)))
}

/// `mm:ss` (o `h:mm:ss` a partir de una hora).
pub fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

pub fn fmt_opt(d: Option<Duration>) -> String {
    d.map(fmt_dur).unwrap_or_else(|| "--:--".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorta_y_rellena() {
        assert_eq!(truncate("canción", 10), "canción");
        assert_eq!(truncate("canción larga", 6), "canci…");
        assert_eq!(truncate("abc", 0), "");
        assert_eq!(pad("ñu", 4), "ñu  ");
        assert_eq!(pad("abcdef", 4), "abc…");
        // Los caracteres anchos ocupan dos columnas.
        assert_eq!(truncate("日本語の歌", 6), "日本…");
        assert_eq!(pad("日本", 5), "日本 ");
    }

    #[test]
    fn formatea_duraciones() {
        assert_eq!(fmt_dur(Duration::from_secs(125)), "02:05");
        assert_eq!(fmt_dur(Duration::from_secs(3725)), "1:02:05");
        assert_eq!(fmt_opt(None), "--:--");
    }
}

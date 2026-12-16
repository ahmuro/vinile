//! Lyrics as the panel shows them: LRC timestamps parsed into timed lines, or plain text.

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Seconds from the start of the track.
    pub time: f64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Synced(Vec<Line>),
    Plain(String),
    Instrumental,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Embedded,
    Lrclib,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Embedded => "From the file",
            Source::Lrclib => "From LRCLIB",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lyrics {
    pub body: Body,
    pub source: Source,
}

/// `[mm:ss.xx]`, `[mm:ss]`, `[h:mm:ss.xxx]` → seconds.
fn stamp(s: &str) -> Option<f64> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let secs: f64 = parts.last()?.replace(',', ".").parse().ok()?;
    let mins: f64 = parts[parts.len() - 2].parse().ok()?;
    let hours: f64 = if parts.len() == 3 { parts[0].parse().ok()? } else { 0.0 };
    if !(0.0..60.0 + 1e-9).contains(&secs) {
        return None;
    }
    Some(hours * 3600.0 + mins * 60.0 + secs)
}

/// Remove word timings (`<mm:ss.xx>`) of "enhanced" LRC.
fn strip_word_times(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        match rest[i..].find('>') {
            Some(j) if stamp(&rest[i + 1..i + j]).is_some() => {
                out.push_str(&rest[..i]);
                rest = &rest[i + j + 1..];
            }
            _ => {
                out.push_str(&rest[..=i]);
                rest = &rest[i + 1..];
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Timed lines from LRC text (with the file's own `[offset:]` applied), or `None` when the text
/// has no timestamps.
pub fn parse_lrc(text: &str) -> Option<Vec<Line>> {
    let mut lines = Vec::new();
    let mut offset = 0.0;
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(r) = rest.strip_prefix('[') {
            let Some(end) = r.find(']') else { break };
            let tag = &r[..end];
            if let Some(t) = stamp(tag) {
                times.push(t);
            } else if let Some(o) = tag.strip_prefix("offset:") {
                // Positive offset: lyrics come earlier.
                offset = o.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
            }
            rest = r[end + 1..].trim_start();
        }
        let text = strip_word_times(rest);
        for t in times {
            lines.push(Line { time: t, text: text.clone() });
        }
    }
    if lines.len() < 2 {
        return None;
    }
    for l in &mut lines {
        l.time = (l.time - offset).max(0.0);
    }
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    Some(lines)
}

/// The line playing at `t` seconds.
pub fn current_line(lines: &[Line], t: f64) -> Option<usize> {
    match lines.partition_point(|l| l.time <= t) {
        0 => None,
        n => Some(n - 1),
    }
}

/// Plain text without timestamps (to show timed lyrics of a track that is not playing).
pub fn as_plain(lines: &[Line]) -> String {
    lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc() {
        let t = "[ar:Someone]\n[offset:+500]\n[00:01.50]First\n[00:03.00][00:10.00]Chorus\n[00:05]Plain <00:05.50>word <00:06.00>timed\n\n";
        let l = parse_lrc(t).unwrap();
        assert_eq!(l.len(), 4);
        assert_eq!(l[0], Line { time: 1.0, text: "First".into() });
        assert_eq!(l[1].text, "Chorus");
        assert!((l[1].time - 2.5).abs() < 1e-9);
        assert_eq!(l[2].text, "Plain word timed");
        assert_eq!(l[3].text, "Chorus");
        assert_eq!(current_line(&l, 0.5), None);
        assert_eq!(current_line(&l, 2.6), Some(1));
        assert_eq!(current_line(&l, 100.0), Some(3));
    }

    #[test]
    fn plain_text_is_not_lrc() {
        assert!(parse_lrc("Just words\n[Chorus]\nmore words").is_none());
        assert_eq!(stamp("1:02:03.5"), Some(3723.5));
        assert_eq!(stamp("ab:cd"), None);
    }
}

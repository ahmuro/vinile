//! Which Vinile this is: its version, and the commit it was built from (found by `build.rs`).
//! Shown in Settings → General → About, by `vinile --version`, and in the log at start-up.

use std::fmt;

pub struct Build {
    pub version: &'static str,
    /// The commit's short hash, as in the packages' versions. Empty if there was no telling:
    /// built from a copy of the source without git's data.
    commit: &'static str,
    /// The commit's date, `2026-12-26`. Can be empty as well.
    date: &'static str,
    /// Built from source with changes that weren't committed.
    modified: bool,
}

pub const THIS: Build = Build {
    version: env!("CARGO_PKG_VERSION"),
    commit: env!("VINILE_COMMIT"),
    date: env!("VINILE_COMMIT_DATE"),
    modified: !env!("VINILE_MODIFIED").is_empty(),
};

impl Build {
    /// "cf0344f, 2026-12-26", or nothing if it isn't known.
    pub fn commit(&self) -> Option<String> {
        if self.commit.is_empty() {
            return None;
        }
        let mut s = self.commit.to_string();
        if !self.date.is_empty() {
            s = format!("{s}, {}", self.date);
        }
        if self.modified {
            s.push_str(", with uncommitted changes");
        }
        Some(s)
    }
}

/// On one line: "Vinile 0.1.0 (cf0344f, 2026-12-26)".
impl fmt::Display for Build {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Vinile {}", self.version)?;
        self.commit().map_or(Ok(()), |c| write!(f, " ({c})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_is_known() {
        let b = |commit, date, modified| Build { version: "1.2.3", commit, date, modified }.to_string();
        assert_eq!(b("cf0344f", "2026-12-26", false), "Vinile 1.2.3 (cf0344f, 2026-12-26)");
        assert_eq!(b("cf0344f", "2026-12-26", true), "Vinile 1.2.3 (cf0344f, 2026-12-26, with uncommitted changes)");
        assert_eq!(b("cf0344f", "", false), "Vinile 1.2.3 (cf0344f)");
        assert_eq!(b("", "", false), "Vinile 1.2.3");
    }

    #[test]
    fn this_build_knows_its_commit() {
        assert_eq!(THIS.version, env!("CARGO_PKG_VERSION"));
        // (Nothing at all is fine: source without git's data.)
        assert!(THIS.commit.is_empty() || (THIS.commit.len() == 7 && THIS.commit.bytes().all(|c| c.is_ascii_hexdigit())), "{:?}", THIS.commit);
        assert!(THIS.date.is_empty() || THIS.date.len() == 10, "{:?}", THIS.date);
    }
}

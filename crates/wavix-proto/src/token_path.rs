//! Broadcast-path patterns used by a token's `pubs` and `subs`.
//!
//! A pattern is a `/`-separated list of segments, relative to the room. A
//! segment is a literal or `*` (exactly one segment); the last segment may be
//! `**` (any run of segments, possibly none). This is a subset of what the
//! relay's own pattern syntax accepts, so a valid pattern here is valid there.

/// Most patterns a token may carry in each of `pubs` and `subs`.
pub const MAX_PATTERNS: usize = 32;
const MAX_SEGMENTS: usize = 8;
const MAX_SEGMENT_LEN: usize = 64;

/// Why a pattern or a path is not acceptable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    Empty,
    TooManySegments,
    BadSegment(String),
    /// `**` anywhere but last.
    MisplacedGlobstar,
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "empty path"),
            Self::TooManySegments => write!(f, "more than {MAX_SEGMENTS} segments"),
            Self::BadSegment(s) => write!(f, "invalid segment {s:?}"),
            Self::MisplacedGlobstar => write!(f, "`**` is only allowed as the last segment"),
        }
    }
}

impl std::error::Error for PathError {}

fn literal_ok(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= MAX_SEGMENT_LEN
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '@'))
}

fn segments(path: &str) -> Vec<&str> {
    path.trim_matches('/').split('/').collect()
}

/// Checks a pattern; `Ok` means [`path_matches`] and the relay accept it.
pub fn validate_pattern(pattern: &str) -> Result<(), PathError> {
    if pattern.trim_matches('/').is_empty() {
        return Err(PathError::Empty);
    }
    let parts = segments(pattern);
    if parts.len() > MAX_SEGMENTS {
        return Err(PathError::TooManySegments);
    }
    for (i, part) in parts.iter().enumerate() {
        match *part {
            "**" if i + 1 != parts.len() => return Err(PathError::MisplacedGlobstar),
            "*" | "**" => {}
            other if literal_ok(other) => {}
            other => return Err(PathError::BadSegment(other.to_string())),
        }
    }
    Ok(())
}

/// Checks a plain path (no wildcard), such as a room.
pub fn validate_path(path: &str) -> Result<(), PathError> {
    if path.trim_matches('/').is_empty() {
        return Err(PathError::Empty);
    }
    let parts = segments(path);
    if parts.len() > MAX_SEGMENTS {
        return Err(PathError::TooManySegments);
    }
    match parts.iter().find(|part| !literal_ok(part)) {
        Some(bad) => Err(PathError::BadSegment((*bad).to_string())),
        None => Ok(()),
    }
}

/// Whether `pattern` admits `path` (both relative to the same room).
pub fn path_matches(pattern: &str, path: &str) -> bool {
    if validate_pattern(pattern).is_err() || validate_path(path).is_err() {
        return false;
    }
    let pat = segments(pattern);
    let parts = segments(path);
    let (head, globstar) = match pat.split_last() {
        Some((&"**", head)) => (head, true),
        _ => (&pat[..], false),
    };
    if globstar {
        parts.len() >= head.len() && head.iter().zip(&parts).all(|(p, s)| *p == "*" || p == s)
    } else {
        parts.len() == head.len() && head.iter().zip(&parts).all(|(p, s)| *p == "*" || p == s)
    }
}

/// Whether any of `patterns` admits `path`.
pub fn any_matches<S: AsRef<str>>(patterns: &[S], path: &str) -> bool {
    patterns.iter().any(|p| path_matches(p.as_ref(), path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_is_one_segment() {
        assert!(path_matches("agent/*", "agent/audio"));
        assert!(!path_matches("agent/*", "agent"));
        assert!(!path_matches("agent/*", "agent/audio/x"));
        assert!(!path_matches("agent/*", "other/audio"));
    }

    #[test]
    fn literal_is_exact() {
        assert!(path_matches("u-42", "u-42"));
        assert!(!path_matches("u-42", "u-421"));
        assert!(!path_matches("u-42", "u-42/audio"));
    }

    #[test]
    fn globstar_takes_any_run_including_none() {
        assert!(path_matches("agent/**", "agent"));
        assert!(path_matches("agent/**", "agent/a/b"));
        assert!(!path_matches("agent/**", "agentx"));
    }

    #[test]
    fn dot_segments_and_bad_patterns_never_match() {
        assert!(!path_matches("agent/*", "agent/.."));
        assert!(!path_matches("**", "../x"));
        assert!(validate_pattern("a/**/b").is_err());
        assert!(validate_pattern("").is_err());
        assert!(validate_pattern("a//b").is_err());
        assert!(validate_pattern("a b").is_err());
        assert!(validate_pattern("a/*").is_ok());
    }

    #[test]
    fn trims_outer_slashes() {
        assert!(path_matches("/agent/*/", "agent/audio"));
    }
}

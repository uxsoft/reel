use std::cmp::Ordering;

use semver::Prerelease;

/// Removes the `v` of a tag such as `v1.2.3`.
pub fn strip_v(version: &str) -> &str {
    match version.strip_prefix('v') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => rest,
        _ => version,
    }
}

/// Dotted numbers of any length, with an optional pre-release. `1.2` equals `1.2.0`.
fn parse(version: &str) -> Option<(Vec<u64>, Prerelease)> {
    let version = strip_v(version.trim()).split('+').next()?;
    let (numbers, pre) = version.split_once('-').unwrap_or((version, ""));
    let mut numbers = numbers
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<Vec<u64>>>()?;
    while numbers.last() == Some(&0) {
        numbers.pop();
    }
    Some((numbers, Prerelease::new(pre).ok()?))
}

/// `None` if either isn't a version number.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(parse(a)?.cmp(&parse(b)?))
}

pub fn is_newer(a: &str, b: &str) -> bool {
    compare(a, b) == Some(Ordering::Greater)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordering() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(is_newer("1.0.0.1", "v1.0"));
        assert!(is_newer("02.10.00.01", "02.09.02.65"));
        assert_eq!(compare("v1.2", "1.2.0"), Some(Ordering::Equal));
        assert_eq!(compare("nightly", "1.0"), None);
        assert!(!is_newer("nightly", "1.0"));
        assert_eq!(strip_v("v1.0"), "1.0");
        assert_eq!(strip_v("vnext"), "vnext");
    }
}

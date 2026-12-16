use std::cmp::Ordering;
use std::fmt;

/// A normalised NVIDIA driver version (e.g. `621.47` or `570.86.16`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DriverVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl DriverVersion {
    fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }

        let parts: Vec<&str> = trimmed.split('.').collect();

        // Marketing versions such as "621.47".
        if parts.len() == 2 {
            let major = parts[0].parse().ok()?;
            let minor = parts[1].parse().ok()?;
            return Some(Self::new(major, minor, 0));
        }

        // Linux driver versions such as "570.86.16".
        if parts.len() == 3
            && let (Ok(major), Ok(minor), Ok(patch)) = (
                parts[0].parse::<u32>(),
                parts[1].parse::<u32>(),
                parts[2].parse::<u32>(),
            )
        {
            return Some(Self::new(major, minor, patch));
        }

        // Windows driver versions such as "32.0.16.2147".
        // NVIDIA encodes its marketing version in the last five digits of the
        // Windows version: 32.0.16.2147 -> 62147 -> 621.47.
        if parts.len() >= 4 {
            let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.len() >= 5 {
                let tail = &digits[digits.len() - 5..];
                let value: u32 = tail.parse().ok()?;
                return Some(Self::new(value / 100, value % 100, 0));
            }
        }

        None
    }

    /// Normalise a Windows or marketing driver version into `471.11` style.
    pub fn normalize(raw: &str) -> Option<String> {
        Self::parse(raw).map(|v| v.to_string())
    }

    pub fn is_newer_than(self, other: Self) -> bool {
        self > other
    }
}

impl Ord for DriverVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
    }
}

impl PartialOrd for DriverVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for DriverVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.patch == 0 {
            write!(f, "{}.{}", self.major, self.minor)
        } else {
            write!(f, "{}.{}.{:02}", self.major, self.minor, self.patch)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_driver_versions() {
        assert_eq!(
            DriverVersion::parse("32.0.16.2147"),
            Some(DriverVersion {
                major: 621,
                minor: 47,
                patch: 0
            })
        );
        assert_eq!(
            DriverVersion::parse("31.0.15.3623"),
            Some(DriverVersion {
                major: 536,
                minor: 23,
                patch: 0
            })
        );
        assert_eq!(
            DriverVersion::parse("27.21.14.5671"),
            Some(DriverVersion {
                major: 456,
                minor: 71,
                patch: 0
            })
        );
    }

    #[test]
    fn parses_marketing_driver_versions() {
        assert_eq!(
            DriverVersion::parse("621.47"),
            Some(DriverVersion {
                major: 621,
                minor: 47,
                patch: 0
            })
        );
        assert_eq!(
            DriverVersion::parse(" 472.12 "),
            Some(DriverVersion {
                major: 472,
                minor: 12,
                patch: 0
            })
        );
        assert_eq!(DriverVersion::parse("not a version"), None);
        assert_eq!(DriverVersion::parse(""), None);
    }

    #[test]
    fn parses_and_compares_linux_driver_versions() {
        let a = DriverVersion::parse("570.86.16").unwrap();
        let b = DriverVersion::parse("570.124.04").unwrap();
        let c = DriverVersion::parse("570.86.17").unwrap();
        assert_eq!(a.to_string(), "570.86.16");
        assert_eq!(b.to_string(), "570.124.04");
        assert!(b.is_newer_than(a));
        assert!(c.is_newer_than(a));
        assert!(!a.is_newer_than(c));
        assert_eq!(
            DriverVersion::normalize("550.54.14").as_deref(),
            Some("550.54.14")
        );
    }

    #[test]
    fn normalizes_versions_for_display() {
        assert_eq!(
            DriverVersion::normalize("32.0.16.2147").as_deref(),
            Some("621.47")
        );
        assert_eq!(
            DriverVersion::normalize("621.47").as_deref(),
            Some("621.47")
        );
    }

    #[test]
    fn compares_versions() {
        let a = DriverVersion::parse("621.47").unwrap();
        let b = DriverVersion::parse("621.40").unwrap();
        let c = DriverVersion::parse("621.47").unwrap();
        assert!(a > b);
        assert!(b < a);
        assert_eq!(a, c);
        assert!(a.is_newer_than(b));
    }
}

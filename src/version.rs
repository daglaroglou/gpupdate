use std::cmp::Ordering;
use std::fmt;

/// A normalised NVIDIA driver version (e.g. `621.47`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DriverVersion {
    pub major: u32,
    pub minor: u32,
}

impl DriverVersion {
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
            return Some(Self { major, minor });
        }

        // Windows driver versions such as "32.0.16.2147".
        // NVIDIA encodes its marketing version in the last five digits of the
        // Windows version: 32.0.16.2147 -> 62147 -> 621.47.
        if parts.len() >= 4 {
            let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.len() >= 5 {
                let tail = &digits[digits.len() - 5..];
                let value: u32 = tail.parse().ok()?;
                return Some(Self {
                    major: value / 100,
                    minor: value % 100,
                });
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
    }
}

impl PartialOrd for DriverVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for DriverVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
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
                minor: 47
            })
        );
        assert_eq!(
            DriverVersion::parse("31.0.15.3623"),
            Some(DriverVersion {
                major: 536,
                minor: 23
            })
        );
        assert_eq!(
            DriverVersion::parse("27.21.14.5671"),
            Some(DriverVersion {
                major: 456,
                minor: 71
            })
        );
    }

    #[test]
    fn parses_marketing_driver_versions() {
        assert_eq!(
            DriverVersion::parse("621.47"),
            Some(DriverVersion {
                major: 621,
                minor: 47
            })
        );
        assert_eq!(
            DriverVersion::parse(" 472.12 "),
            Some(DriverVersion {
                major: 472,
                minor: 12
            })
        );
        assert_eq!(DriverVersion::parse("not a version"), None);
        assert_eq!(DriverVersion::parse(""), None);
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

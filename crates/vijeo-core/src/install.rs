use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

/// Product version (`FileVersion` of `Vijeo-Frame.exe`, e.g. `6.3.0.103`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub build: u16,
}

impl Version {
    pub const fn new(major: u16, minor: u16, patch: u16, build: u16) -> Self {
        Self { major, minor, patch, build }
    }

    /// Accepts 1 to 4 dot-separated components (`"6.3"`, `"6.3.0.103"`).
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = [0u16; 4];
        let mut n = 0;
        for p in s.trim().split('.') {
            if n == 4 {
                return None;
            }
            parts[n] = p.trim().parse().ok()?;
            n += 1;
        }
        (n > 0).then(|| Self::new(parts[0], parts[1], parts[2], parts[3]))
    }

    /// `major.minor`, which identifies a backend.
    pub fn short(&self) -> String {
        format!("{}.{}", self.major, self.minor)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}.{}", self.major, self.minor, self.patch, self.build)
    }
}

impl Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid Vijeo version: '{s}'")))
    }
}

impl JsonSchema for Version {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Version".into()
    }
    fn json_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        String::json_schema(g)
    }
}

/// A Vijeo-Designer installation found on the machine.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Installation {
    /// `FileVersion` of `Vijeo-Frame.exe` (or the registry version if unreadable).
    pub product_version: Version,
    /// `...\Vijeo-Frame` directory.
    pub frame_dir: PathBuf,
    /// Registry key of the installation (`...\Vijeo-Designer63\06.30`).
    pub registry_key: String,
}

impl Installation {
    pub fn frame_exe(&self) -> PathBuf {
        self.frame_dir.join("Vijeo-Frame.exe")
    }

    /// Root directory of the installation (parent of `Vijeo-Frame`).
    pub fn root_dir(&self) -> PathBuf {
        self.frame_dir.parent().map(PathBuf::from).unwrap_or_else(|| self.frame_dir.clone())
    }
}

/// Degree to which a backend supports an installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Support {
    No,
    /// Unverified but close version: starts with unverified capabilities disabled.
    Compatible,
    Exact,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_versions() {
        assert_eq!(Version::parse("6.3.0.103"), Some(Version::new(6, 3, 0, 103)));
        assert_eq!(Version::parse("6.3"), Some(Version::new(6, 3, 0, 0)));
        assert_eq!(Version::parse(" 6.2.10 "), Some(Version::new(6, 2, 10, 0)));
        assert_eq!(Version::parse(""), None);
        assert_eq!(Version::parse("6.x"), None);
        assert_eq!(Version::parse("1.2.3.4.5"), None);
        assert!(Version::new(6, 3, 0, 103) > Version::new(6, 2, 9, 999));
        assert_eq!(Version::new(6, 3, 0, 103).short(), "6.3");
    }
}

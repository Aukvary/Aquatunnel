use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::Deserialize;

const DEFAULT_COLORS: &str = include_str!("colors.toml");
const MAX_COLORS_BYTES: u64 = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        let error = || serde::de::Error::custom("expected a color in #RRGGBB format");
        let value = value
            .strip_prefix('#')
            .filter(|v| v.len() == 6)
            .ok_or_else(error)?;
        if !value.as_bytes().iter().all(u8::is_ascii_hexdigit) {
            return Err(error());
        }
        let hex = u32::from_str_radix(value, 16).map_err(|_| error())?;
        Ok(Self((hex >> 16) as u8, (hex >> 8) as u8, hex as u8))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    pub background: Rgb,
    pub panel: Rgb,
    pub virtual_panel: Rgb,
    pub outline: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub warning: Rgb,
    pub danger: Rgb,
}

impl Default for Palette {
    fn default() -> Self {
        toml::from_str(DEFAULT_COLORS).expect("bundled colors.toml must parse")
    }
}

pub fn path() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        })
        .map(|path| path.join("aquatunnel/colors.toml"))
}

fn initialize(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(_) => return Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let directory = path.parent().expect("palette path includes its directory");
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(DEFAULT_COLORS.as_bytes())?;
    match temporary.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err.error),
    }
}

fn load(path: &Path) -> Result<Palette, String> {
    let parse = || -> Result<Palette, Box<dyn std::error::Error>> {
        if !path.metadata()?.is_file() {
            return Err("expected a regular file".into());
        }
        let mut text = String::new();
        fs::File::open(path)?
            .take(MAX_COLORS_BYTES + 1)
            .read_to_string(&mut text)?;
        if text.len() as u64 > MAX_COLORS_BYTES {
            return Err("file exceeds 8 KiB".into());
        }
        Ok(toml::from_str(&text)?)
    };
    parse().map_err(|err| {
        let message = err.to_string();
        format!(
            "{} · {}",
            path.display(),
            message.lines().next().unwrap_or(&message)
        )
    })
}

/// Tracks file contents by path so atomic replacement and symlinks are observed.
pub struct Watcher {
    path: PathBuf,
    previous: Option<Result<Palette, String>>,
    initialization_error: Option<String>,
}

impl Watcher {
    pub fn new(path: PathBuf) -> Self {
        let initialization_error = initialize(&path)
            .err()
            .map(|err| format!("{} · {err}", path.display()));
        Self {
            path,
            previous: None,
            initialization_error,
        }
    }

    pub fn poll(&mut self) -> Option<Result<Palette, String>> {
        let result = self
            .initialization_error
            .take()
            .map_or_else(|| load(&self.path), Err);
        if self.previous.as_ref() == Some(&result) {
            return None;
        }
        self.previous = Some(result.clone());
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_open_creates_defaults_and_replacement_is_observed() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("aquatunnel/colors.toml");
        let mut watcher = Watcher::new(path.clone());
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_COLORS);
        assert_eq!(watcher.poll(), Some(Ok(Palette::default())));
        assert_eq!(watcher.poll(), None);

        fs::write(&path, "text = 'invalid'").unwrap();
        assert!(matches!(watcher.poll(), Some(Err(_))));
        assert_eq!(watcher.poll(), None);
        let file = path.with_extension("tmp");
        fs::write(&file, DEFAULT_COLORS.replace("#72DFCF", "#F2C06C")).unwrap();
        fs::rename(&file, &path).unwrap();
        assert_eq!(watcher.poll().unwrap().unwrap().accent, Rgb(242, 192, 108));
    }

    #[test]
    fn existing_invalid_file_is_preserved_and_reported() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("colors.toml");
        fs::write(&path, DEFAULT_COLORS.replace("#72DFCF", "#xxDFCF")).unwrap();
        let original = fs::read(&path).unwrap();
        let mut watcher = Watcher::new(path.clone());
        assert!(matches!(watcher.poll(), Some(Err(_))));
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Script preferences and fallback order follow Siril src/core/initfile.c.
// Copyright (C) 2012-2021 team free-astro.

use siril_core::script::SessionOptions;
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_CONFIG: u64 = 1024 * 1024;

pub(super) struct Config {
    pub options: SessionOptions,
    /// Path used by the next `writeinitfile()` (upstream `com.initfile`).
    pub initfile: Option<PathBuf>,
    /// Set when an existing file was read successfully.
    pub loaded: Option<PathBuf>,
}

impl Config {
    /// Port of `checkinitfile()`: the file given with `-i` is tried first, then
    /// the default location, which is created (and written with the defaults)
    /// when it does not exist yet.
    pub fn open(explicit: Option<PathBuf>) -> io::Result<Self> {
        if let Some(path) = &explicit {
            if let Ok(options) = read_config(path) {
                return Ok(Self {
                    options,
                    initfile: Some(path.clone()),
                    loaded: Some(path.clone()),
                });
            }
        }
        let Some(default) = default_path() else {
            return Ok(Self {
                options: SessionOptions::default(),
                initfile: explicit,
                loaded: None,
            });
        };
        if !default.exists() {
            // `g_file_test(config_file)` is FALSE here, so the directory is
            // (re)created and reported even when it already exists.
            let dir = default.parent().unwrap_or(&default);
            fs::create_dir_all(dir).map_err(|error| {
                eprintln!("Failed to create config dir {}!", dir.display());
                error
            })?;
            eprintln!("Created config dir {}", dir.display());
        }
        let mut config = Self {
            options: SessionOptions::default(),
            initfile: Some(default.clone()),
            loaded: None,
        };
        match read_config(&default) {
            Ok(options) => {
                config.options = options;
                config.loaded = Some(default);
            }
            // The file does not exist (or is unreadable): write the defaults.
            Err(_) => {
                config.options = SessionOptions::default();
                config.save()?;
            }
        }
        Ok(config)
    }

    /// Port of `writeinitfile()`: serialises the preferences we honour back to
    /// the init file so subsequent runs read the same settings.
    pub fn save(&self) -> io::Result<()> {
        let Some(path) = &self.initfile else {
            return Ok(());
        };
        let options = &self.options;
        let offset = options.bayer_offset;
        let (af, sample) = (
            options.xtrans_af,
            options.xtrans_sample,
        );
        let rect = |value: (usize, usize, usize, usize)| {
            format!("[{}, {}, {}, {}]", value.0, value.1, value.2, value.3)
        };
        let body = format!(
            "misc-settings: {{
  check_requires = {};
  FITS_type = {};
}};
             debayer-settings: {{
  debayer_algo = {};
  bayer_pattern = {};
               use_bayer_header = {};
  roworder_top_down = {};
               x_bayer_offset = {};
  y_bayer_offset = {};
}};
             prepro-settings: {{
  xtrans_af = {};
  xtrans_sample = {};
}};
",
            options.check_requires,
            if options.force_16bit { 0 } else { 1 },
            options.debayer_algo,
            options.bayer_pattern,
            options.use_bayer_header,
            options.roworder_top_down,
            offset[0],
            offset[1],
            af.map_or_else(|| "[0, 0, 0, 0]".to_owned(), rect),
            sample.map_or_else(|| "[0, 0, 0, 0]".to_owned(), rect),
        );
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, body)
    }
}

/// `siril_get_config_dir()/siril/siril.config`.
fn default_path() -> Option<PathBuf> {
    let dir = env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| {
            if cfg!(windows) {
                env::var_os("APPDATA")
            } else {
                env::var_os("HOME").map(|home| PathBuf::from(home).join(".config").into_os_string())
            }
        })?;
    Some(PathBuf::from(dir).join("siril").join(CONFIG_FILE))
}

const CONFIG_FILE: &str = "siril.config";

fn read_config(path: &Path) -> io::Result<SessionOptions> {
    let mut source = String::new();
    File::open(path)?
        .take(MAX_CONFIG + 1)
        .read_to_string(&mut source)?;
    if source.len() as u64 > MAX_CONFIG {
        return Err(invalid());
    }
    parse(&source).ok_or_else(invalid)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Siril configuration")
}

enum Value {
    Group(BTreeMap<String, Value>),
    List(Vec<Value>),
    Integer(i64),
    Bool(bool),
    Other,
}

fn parse_rect(val: Option<&Value>) -> Option<(usize, usize, usize, usize)> {
    let Value::List(items) = val? else {
        return None;
    };
    if items.len() != 4 {
        return None;
    }
    let mut out = [0usize; 4];
    for (slot, item) in out.iter_mut().zip(items.iter()) {
        let Value::Integer(v) = item else {
            return None;
        };
        if *v < 0 {
            return None;
        }
        *slot = *v as usize;
    }
    Some((out[0], out[1], out[2], out[3]))
}

fn parse(source: &str) -> Option<SessionOptions> {
    let mut parser = Parser { rest: source };
    let root = parser.group(None, 0)?;
    let mut options = SessionOptions::default();
    if let Some(Value::Group(misc)) = root.get("misc-settings") {
        if let Some(Value::Integer(depth)) = misc.get("FITS_type") {
            options.force_16bit = *depth == 0;
        }
        if let Some(Value::Bool(check)) = misc.get("check_requires") {
            options.check_requires = *check;
        }
    }
    if let Some(Value::Group(debayer)) = root.get("debayer-settings") {
        if let Some(Value::Bool(v)) = debayer.get("use_bayer_header") {
            options.use_bayer_header = *v;
        }
        if let Some(Value::Integer(v)) = debayer.get("bayer_pattern") {
            if *v >= 0 {
                options.bayer_pattern = *v as u32;
            }
        }
        if let Some(Value::Bool(v)) = debayer.get("roworder_top_down") {
            options.roworder_top_down = *v;
        }
        for (axis, key) in ["x_bayer_offset", "y_bayer_offset"].into_iter().enumerate() {
            if let Some(Value::Integer(v)) = debayer.get(key)
                && let Ok(value) = i32::try_from(*v)
            {
                options.bayer_offset[axis] = value;
            }
        }
        if let Some(Value::Integer(v)) = debayer.get("debayer_algo") {
            if *v >= 0 {
                options.debayer_algo = *v as u32;
            }
        }
    }
    if let Some(Value::Group(prepro)) = root.get("prepro-settings") {
        if let Some(rect) = parse_rect(prepro.get("xtrans_af")) {
            options.xtrans_af = Some(rect);
        }
        if let Some(rect) = parse_rect(prepro.get("xtrans_sample")) {
            options.xtrans_sample = Some(rect);
        }
    }
    Some(options)
}

struct Parser<'a> {
    rest: &'a str,
}

impl<'a> Parser<'a> {
    fn trim(&mut self) -> Option<()> {
        loop {
            self.rest = self
                .rest
                .trim_start_matches(|c: char| c.is_ascii_whitespace());
            if self.rest.starts_with('#') || self.rest.starts_with("//") {
                self.rest = self.rest.split_once('\n').map_or("", |(_, tail)| tail);
            } else if let Some(comment) = self.rest.strip_prefix("/*") {
                self.rest = comment.split_once("*/")?.1;
            } else {
                return Some(());
            }
        }
    }

    fn take(&mut self, ch: char) -> bool {
        if let Some(rest) = self.rest.strip_prefix(ch) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn token(&mut self, chars: impl Fn(char) -> bool) -> Option<&'a str> {
        let end = self
            .rest
            .find(|c: char| !chars(c))
            .unwrap_or(self.rest.len());
        if end == 0 {
            return None;
        }
        let (token, tail) = self.rest.split_at(end);
        self.rest = tail;
        Some(token)
    }

    fn group(&mut self, end: Option<char>, depth: u8) -> Option<BTreeMap<String, Value>> {
        let mut fields = BTreeMap::new();
        loop {
            self.trim()?;
            if end.map_or(self.rest.is_empty(), |ch| self.take(ch)) {
                return Some(fields);
            }
            let first = self.rest.as_bytes().first()?;
            if !first.is_ascii_alphabetic() && *first != b'*' {
                return None;
            }
            let key = self.token(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '*'))?;
            self.trim()?;
            if !self.take('=') && !self.take(':') {
                return None;
            }
            if fields.insert(key.to_owned(), self.value(depth)?).is_some() {
                return None;
            }
            self.trim()?;
            // libconfig permits omitted separators between group entries.
            if !self.take(';') {
                self.take(',');
            }
        }
    }

    fn value(&mut self, depth: u8) -> Option<Value> {
        if depth >= 32 {
            return None;
        }
        self.trim()?;
        if self.take('{') {
            return self.group(Some('}'), depth + 1).map(Value::Group);
        }
        for (open, end) in [('[', ']'), ('(', ')')] {
            if self.take(open) {
                self.trim()?;
                let mut items = Vec::new();
                while !self.take(end) {
                    items.push(self.value(depth + 1)?);
                    self.trim()?;
                    if self.take(end) {
                        break;
                    }
                    if !self.take(',') {
                        return None;
                    }
                    self.trim()?;
                }
                return Some(Value::List(items));
            }
        }
        if self.take('"') {
            loop {
                let mut closed = false;
                while let Some(c) = self.rest.chars().next() {
                    self.rest = &self.rest[c.len_utf8()..];
                    if c == '"' {
                        closed = true;
                        break;
                    }
                    if c == '\\' {
                        self.rest = &self.rest[self.rest.chars().next()?.len_utf8()..];
                    }
                }
                if !closed {
                    return None;
                }
                self.trim()?;
                if !self.take('"') {
                    return Some(Value::Other);
                }
            }
        }
        let atom = self.token(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))?;
        if atom.eq_ignore_ascii_case("true") {
            return Some(Value::Bool(true));
        }
        if atom.eq_ignore_ascii_case("false") {
            return Some(Value::Bool(false));
        }
        let literal = atom.trim_end_matches(['l', 'L']);
        if let Ok(n) = literal.parse() {
            return Some(Value::Integer(n));
        }
        if let Some(hex) = literal
            .strip_prefix("0x")
            .or_else(|| literal.strip_prefix("0X"))
        {
            return i64::from_str_radix(hex, 16).ok().map(Value::Integer);
        }
        atom.parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|_| Value::Other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn consumes_groups_and_comments_without_matching_fake_keys() {
        let opts = parse(
            r#"
            working-directory = "misc-settings: { FITS_type = 0; };";
            /* misc-settings = { FITS_type = 0; }; */
            misc-settings: { check_requires = false; FITS_type = 0x1; scripts_paths=("a", "b"); };
            prepro-settings = { xtrans_af = [0, 0, 1, 1]; };
            debayer-settings = { bayer_pattern = 1; debayer_algo = 4; use_bayer_header = false;
                roworder_top_down = false; x_bayer_offset = 1; y_bayer_offset = -1; };
        "#,
        )
        .unwrap();
        assert!(!opts.force_16bit && !opts.check_requires);
        assert_eq!(opts.xtrans_af, Some((0, 0, 1, 1)));
        assert_eq!(opts.debayer_algo, 4);
        assert_eq!(opts.bayer_pattern, 1);
        assert_eq!(opts.bayer_offset, [1, -1]);
        assert!(!opts.use_bayer_header && !opts.roworder_top_down);
        let opts = parse("misc-settings = { FITS_type = 0; };").unwrap();
        assert!(opts.force_16bit && opts.check_requires);
        assert!(parse("misc-settings = { FITS_type = 0;").is_none());
    }
}

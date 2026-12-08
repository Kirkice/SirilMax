// SPDX-License-Identifier: GPL-3.0-or-later
// Script preferences and fallback order follow Siril src/core/initfile.c.
// Copyright (C) 2012-2021 team free-astro.

use siril_core::script::SessionOptions;
use std::{
    collections::BTreeMap,
    env,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_CONFIG: u64 = 1024 * 1024;

pub(super) struct Config {
    pub options: SessionOptions,
    pub loaded: Option<PathBuf>,
}

impl Config {
    pub fn load(explicit: Option<PathBuf>) -> Self {
        let fallback = env::var_os("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if cfg!(windows) {
                    env::var_os("APPDATA")
                } else {
                    env::var_os("HOME")
                        .map(|home| PathBuf::from(home).join(".config").into_os_string())
                }
            })
            .map(|dir| PathBuf::from(dir).join("siril").join("siril.config"));
        for path in explicit.into_iter().chain(fallback) {
            if let Ok(options) = read_config(&path) {
                return Self {
                    options,
                    loaded: Some(path),
                };
            }
        }
        Self {
            options: SessionOptions::default(),
            loaded: None,
        }
    }
}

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
    Integer(i64),
    Bool(bool),
    Other,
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
                while !self.take(end) {
                    self.value(depth + 1)?;
                    self.trim()?;
                    if self.take(end) {
                        break;
                    }
                    if !self.take(',') {
                        return None;
                    }
                    self.trim()?;
                }
                return Some(Value::Other);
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
        "#,
        )
        .unwrap();
        assert!(!opts.force_16bit && !opts.check_requires);
        let opts = parse("misc-settings = { FITS_type = 0; };").unwrap();
        assert!(opts.force_16bit && opts.check_requires);
        assert!(parse("misc-settings = { FITS_type = 0;").is_none());
    }
}

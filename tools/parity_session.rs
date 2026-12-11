// SPDX-License-Identifier: GPL-3.0-or-later
// Numeric oracle adapter for native GUI-only commands. This is not the product CLI:
// it invokes the production interactive Session API without changing scriptability.
use siril_core::script::{Message, Session};
use std::{env, fs, io, path::PathBuf, process::ExitCode};

fn run() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let directory = PathBuf::from(args.next().ok_or_else(|| io::Error::other("missing working directory"))?);
    let file = PathBuf::from(args.next().ok_or_else(|| io::Error::other("missing commands file"))?);
    if args.next().is_some() {
        return Err(io::Error::other("expected directory and commands file"));
    }
    let mut session = Session::new(directory)?;
    for line in fs::read_to_string(file)?.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') { continue; }
        if line.trim().eq_ignore_ascii_case("exit") { break; }
        session.command_line(line, |message| match message {
            Message::Log(text) => println!("log: {text}"),
            Message::Raw(text) => println!("{text}"),
        })?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
    }
}

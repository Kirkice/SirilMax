// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{fits::FitsImage, script::Session};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, BufReader},
    path::PathBuf,
    process::ExitCode,
};

const USAGE: &str = "Usage: siril-max-cli [-d <directory>] -s <script.ssf | ->\n       siril-max-cli inspect <image.fit>";

fn main() -> ExitCode {
    run(std::env::args_os().skip(1))
}

fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    let args: Vec<_> = args.collect();
    if args.iter().any(|arg| arg == "-s" || arg == "--script")
        && !args.first().is_some_and(|arg| arg == "inspect")
    {
        return match run_script(args.into_iter()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    let mut args = args.into_iter();
    match (args.next(), args.next(), args.next()) {
        (Some(flag), None, None) if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        (Some(command), Some(path), None) if command == "inspect" => match FitsImage::open(path) {
            Ok(image) => {
                let (min, max) = image.min_max();
                println!(
                    "{} × {}  |  {} channel(s)  |  BITPIX {}",
                    image.width(),
                    image.height(),
                    image.channels(),
                    image.bitpix()
                );
                println!("Min: {min}  Max: {max}");
                for key in ["OBJECT", "INSTRUME", "EXPTIME", "GAIN", "BAYERPAT"] {
                    if let Some(value) = image.keyword(key) {
                        println!("{key}: {value}");
                    }
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("Cannot open FITS: {error}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run_script(mut args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let mut workdir = None;
    let mut script = None;
    while let Some(arg) = args.next() {
        let option = if arg == "-s" || arg == "--script" {
            &mut script
        } else if arg == "-d" || arg == "--directory" {
            &mut workdir
        } else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE));
        };
        if option.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "duplicate option",
            ));
        }
        *option = Some(
            args.next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, USAGE))?,
        );
    }
    let script = script.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, USAGE))?;
    let cwd = std::env::current_dir()?;
    let directory = workdir.map_or_else(|| cwd.clone(), |path| cwd.join(path));
    let mut session = Session::new(&directory)?;
    if script == "-" {
        session.run(io::stdin().lock(), |msg| println!("{msg}"))?;
    } else {
        let path = PathBuf::from(script);
        let file = File::open(cwd.join(&path)).or_else(|error| {
            if error.kind() == io::ErrorKind::NotFound && path.is_relative() {
                File::open(directory.join(&path))
            } else {
                Err(error)
            }
        })?;
        session.run(BufReader::new(file), |msg| println!("{msg}"))?;
    }
    println!("Script execution finished successfully.");
    Ok(())
}

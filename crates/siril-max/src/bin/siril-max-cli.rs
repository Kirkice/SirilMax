// SPDX-License-Identifier: GPL-3.0-or-later

mod cli_config;

use siril_core::{fits::FitsImage, image_io::import_formats, script::Session};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, BufReader},
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "Usage: siril-max-cli [-i <configuration>] [-d <directory>] -s <script.ssf | ->\n       siril-max-cli --version | --format\n       siril-max-cli inspect <image.fit>";
// Match the compatibility version reported by the pinned unstable CLI.
const VERSION: &str = "siril 0.99.11-5a770750";

fn main() -> ExitCode {
    run(std::env::args_os().skip(1))
}

fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    let mut args = args.peekable();
    if args.peek().is_some_and(|arg| arg == "inspect") {
        args.next();
        if let (Some(path), None) = (args.next(), args.next()) {
            return exit_status(inspect(Path::new(&path)));
        }
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let mut options = ScriptArgs::default();
    while let Some(arg) = args.next() {
        let (name, attached) = match arg.to_str().and_then(|s| s.split_once('=')) {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.into())),
            _ => (arg.to_str().unwrap_or_default(), None),
        };
        let slot = match name {
            "--help" | "-h" if attached.is_none() => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--version" | "-v" if attached.is_none() => {
                println!("{VERSION}");
                return ExitCode::SUCCESS;
            }
            "--format" | "-f" if attached.is_none() => {
                print_formats();
                return ExitCode::SUCCESS;
            }
            "-s" | "--script" => &mut options.script,
            "-d" | "--directory" => &mut options.directory,
            "-i" | "--initfile" => &mut options.initfile,
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        };
        let Some(value) = attached.or_else(|| args.next()) else {
            eprintln!("Missing argument for {name}");
            return ExitCode::from(2);
        };
        *slot = Some(value.into());
    }
    if options.script.is_none() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    exit_status(run_script(options))
}

fn exit_status(result: io::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn inspect(path: &Path) -> io::Result<()> {
    let image = FitsImage::open(path)
        .map_err(|e| io::Error::new(e.kind(), format!("Cannot open FITS: {e}")))?;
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
    Ok(())
}

// Layout/order follow Siril src/io/conversion.c. Do not list unported codecs.
fn print_formats() {
    let separator = "=======================================================";
    println!("{separator}\n[            Supported image file formats             ]\n{separator}");
    for (label, extensions) in import_formats() {
        let patterns = extensions
            .iter()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>();
        println!("{label}\t({})", patterns.join(", "));
    }
}

#[derive(Default)]
struct ScriptArgs {
    directory: Option<PathBuf>,
    script: Option<PathBuf>,
    initfile: Option<PathBuf>,
}

fn run_script(options: ScriptArgs) -> io::Result<()> {
    let script = options
        .script
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, USAGE))?;
    let cwd = std::env::current_dir()?;
    // The pinned CLI loads its configuration before changing directories.
    let config = cli_config::Config::load(options.initfile.map(|path| cwd.join(path)));
    if let Some(path) = config.loaded {
        println!("Loading init file: '{}'", path.display());
    }
    let directory = options
        .directory
        .map_or_else(|| cwd.clone(), |path| cwd.join(path));
    let mut session = Session::with_options(&directory, config.options)?;
    if script == Path::new("-") {
        session.run(io::stdin().lock(), |msg| println!("{msg}"))?;
    } else {
        // Resolve only after -d, just like Siril's g_file_new_for_path call.
        let file = File::open(directory.join(&script)).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    error.kind(),
                    format!(
                        "File [{}] does not exist (from CWD, use absolute path?)",
                        script.display()
                    ),
                )
            } else {
                error
            }
        })?;
        session.run(BufReader::new(file), |msg| println!("{msg}"))?;
    }
    println!("Script execution finished successfully.");
    Ok(())
}

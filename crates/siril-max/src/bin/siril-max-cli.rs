// SPDX-License-Identifier: GPL-3.0-or-later

mod cli_config;

use siril_core::{
    fits::FitsImage,
    image_io::import_formats,
    script::{Message, Session},
};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "Usage: siril-max-cli [-i <configuration>] [-d <directory>] -s <script.ssf | ->\n       siril-max-cli --version | --format\n       siril-max-cli inspect <image.fit>";
// Match the compatibility version reported by the pinned unstable CLI.
const VERSION: &str = "siril 0.99.11-5a770750";
const BANNER_VERSION: &str = "0.99.11";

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
    run_script(options)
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

fn run_script(options: ScriptArgs) -> ExitCode {
    let Some(script) = options.script else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    // Upstream prints the banner and the supported file types before
    // `checkinitfile()` runs.
    log_line(&format!("Welcome to siril v{BANNER_VERSION}"));
    log_line(&format!(
        "Supported file types: {}",
        supported_file_types()
    ));
    // The pinned CLI loads its configuration before changing directories.
    let config = match cli_config::Config::open(options.initfile.map(|path| cwd.join(path))) {
        Ok(config) => config,
        Err(_) => {
            eprintln!("Could not load or create settings file, exiting.");
            return ExitCode::FAILURE;
        }
    };
    if let Some(path) = &config.loaded {
        log_line(&format!("Loading init file: '{}'", path.display()));
    }
    let directory = options
        .directory
        .map_or_else(|| cwd.clone(), |path| cwd.join(path));
    let mut session = match Session::with_options(&directory, config.options) {
        Ok(session) => session,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    log_line(&format!(
        "Setting CWD (Current Working Directory) to '{}'",
        session.directory().display()
    ));
    let processors = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    log_line(&format!(
        "Parallel processing enabled: Using {processors} logical {}.",
        if processors == 1 {
            "processor"
        } else {
            "processors"
        }
    ));
    let mut source = String::new();
    let opened = if script == Path::new("-") {
        io::stdin().read_to_string(&mut source)
    } else {
        match File::open(session.directory().join(&script)) {
            Ok(mut file) => file.read_to_string(&mut source),
            Err(_) => {
                log_line(&format!(
                    "File [{}] does not exist (from CWD, use absolute path?)",
                    script.display()
                ));
                return ExitCode::FAILURE;
            }
        }
    };
    if let Err(error) = opened {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    let result = session.run(source.as_bytes(), print_message);
    // `writeinitfile()` runs at the end of every script, before the caller
    // restores the working directory and stops the pipe threads.
    if let Err(error) = config.save() {
        eprintln!("Error while writing file: {error}");
    }
    match result {
        Ok(()) => {
            // `main-cli.c` only restores the working directory (and then stops
            // the pipe threads) when `execute_script()` succeeded.
            log_line(&format!(
                "Setting CWD (Current Working Directory) to '{}'",
                session.directory().display()
            ));
            println!("closing pipes");
            ExitCode::SUCCESS
        }
        // The session already logged the failure and the exit trailer.
        Err(_) => ExitCode::FAILURE,
    }
}

fn log_line(message: &str) {
    println!("log: {message}");
}

fn print_message(message: Message) {
    match message {
        Message::Log(text) => log_line(text),
        Message::Raw(text) => println!("{text}"),
    }
}

fn supported_file_types() -> String {
    let formats = import_formats().map(|(name, _)| name).collect::<Vec<_>>();
    let mut parts = vec![
        "BMP images",
        "PIC images (IRIS)",
        "PGM and PPM binary images",
    ];
    if formats.contains(&"RAW") {
        parts.push("RAW images");
    }
    parts.push("FITS-CFA images");
    parts.push("SER sequences");
    parts.push("TIFF images");
    parts.push("JPG images");
    parts.push("PNG images");
    if formats.contains(&"HEIF") {
        parts.push("HEIF images");
    }
    format!("{}.", parts.join(", "))
}

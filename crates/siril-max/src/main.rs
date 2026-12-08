// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod siril_assets;

#[cfg(windows)]
fn main() {
    let mut classic = false;
    let mut path = None;
    for arg in std::env::args_os().skip(1) {
        if arg == "--classic-ui" {
            classic = true;
        } else if path.is_none() {
            path = Some(arg.into());
        }
    }
    desktop::run(path, classic);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Siril Max desktop application currently targets Windows.");
    std::process::exit(1);
}

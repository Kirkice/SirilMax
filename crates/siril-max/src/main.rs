// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod siril_assets;

#[cfg(windows)]
fn main() {
    desktop::run(std::env::args_os().nth(1).map(Into::into));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Siril Max desktop application currently targets Windows.");
    std::process::exit(1);
}

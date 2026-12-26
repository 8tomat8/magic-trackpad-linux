use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use mt2d::curve::{Curve, k, ppm, stretch};
use mt2d::service::{self, log};
use mt2d::settings::{self, POINTER_TRACKING, Settings};

const USAGE: &str = "usage: mt2d run [--config PATH]\n       mt2d check [--config PATH]\n       mt2d table [--config PATH]\n       mt2d template\n       mt2d --version";

/// The settings path for the arguments after the command: none, or `--config PATH`.
fn config(rest: &[OsString]) -> Option<PathBuf> {
    match rest {
        [] => Some(settings::file_path()),
        [flag, path] if flag == "--config" => Some(PathBuf::from(path)),
        _ => None,
    }
}

/// §13 `mt2d table`.
fn table(config: &Path) {
    let tuned = service::load(config).map_or_else(Settings::default, |(tuned, _)| tuned);
    let curve = Curve::for_index(tuned.0[POINTER_TRACKING]);
    println!("K = {:.5} px/mm", k(&tuned));
    println!("{:>6} {:>9} {:>9} {:>8}", "mm/s", "ppm", "px/s", "ppm/K");
    for speed in [5.0, 10.0, 25.0, 50.0, 100.0, 150.0, 250.0, 400.0] {
        let ppm = ppm(&tuned, &curve, speed);
        println!("{speed:>6} {ppm:>9.4} {:>9.1} {:>8.5}", ppm * speed, stretch(&tuned, &curve, speed));
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let (command, rest) = match args.split_first() {
        Some((command, rest)) => (command.to_str(), rest),
        None => (None, &[][..]),
    };
    let code = match (command, config(rest)) {
        (Some("run"), Some(path)) => match service::run(&path) {
            Ok(()) => 0,
            Err(e) => {
                log(&format!("fatal: {e}"));
                1
            }
        },
        (Some("check"), Some(path)) => u8::from(!service::check(Path::new("/sys"), &path)),
        (Some("table"), Some(path)) => {
            table(&path);
            0
        }
        (Some("template"), _) if rest.is_empty() => {
            print!("{}", settings::template());
            0
        }
        (Some("--version"), _) if rest.is_empty() => {
            println!("mt2d {}", env!("CARGO_PKG_VERSION"));
            0
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    };
    ExitCode::from(code)
}

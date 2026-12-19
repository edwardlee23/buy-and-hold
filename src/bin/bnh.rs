//! bnh: the command-line tool of Buy and Hold. See `buy_and_hold::cli`.

use std::io::{BufWriter, Write};
use std::process::ExitCode;

use buy_and_hold::cli;
use buy_and_hold::env::AppEnv;

fn main() -> ExitCode {
    let (env, problems) = AppEnv::system();
    let stderr = std::io::stderr();
    let mut err = stderr.lock();
    // Steam not found is said again where it matters; a missing user folder is not.
    for p in problems {
        let _ = writeln!(err, "{p}");
    }
    // The standard output writes UTF-16 to a console window, so any text shows in the old
    // console too, whatever its code page; to a pipe or a file it writes UTF-8.
    let mut out = BufWriter::new(std::io::stdout().lock());
    let code = cli::run(std::env::args_os(), env, &mut out, &mut err);
    ExitCode::from(code)
}

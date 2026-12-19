//! bnh: the command-line tool of Buy and Hold. See `buy_and_hold::cli`.

use std::io::BufWriter;
use std::process::ExitCode;

use buy_and_hold::cli;
use buy_and_hold::env::AppEnv;

fn main() -> ExitCode {
    let stderr = std::io::stderr();
    let mut err = stderr.lock();
    // The standard output writes UTF-16 to a console window, so any text shows in the old
    // console too, whatever its code page; to a pipe or a file it writes UTF-8.
    let mut out = BufWriter::new(std::io::stdout().lock());
    // What AppEnv::system finds wrong is said by cli, once a command reads the data.
    let code = cli::run_in(std::env::args_os(), AppEnv::system(), &mut out, &mut err);
    ExitCode::from(code)
}

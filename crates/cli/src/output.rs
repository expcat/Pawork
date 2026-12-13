use std::fmt;
use std::io::{self, Write};

pub(crate) fn print_stdout(arguments: fmt::Arguments<'_>) {
    let result = io::stdout().lock().write_fmt(arguments);
    if let Err(error) = result {
        exit_on_broken_pipe(&error);
        panic!("failed printing to stdout: {error}");
    }
}

pub(crate) fn println_stdout(arguments: fmt::Arguments<'_>) {
    let mut stdout = io::stdout().lock();
    let result = stdout
        .write_fmt(arguments)
        .and_then(|()| stdout.write_all(b"\n"));
    if let Err(error) = result {
        exit_on_broken_pipe(&error);
        panic!("failed printing to stdout: {error}");
    }
}

pub(crate) fn flush_stdout() -> io::Result<()> {
    io::stdout().flush().map_err(|error| {
        exit_on_broken_pipe(&error);
        error
    })
}

fn exit_on_broken_pipe(error: &io::Error) {
    if error.kind() == io::ErrorKind::BrokenPipe {
        std::process::exit(0);
    }
}

mod args;
mod framed;
mod merge;
mod output;
mod pack;
mod pdf;
#[cfg(test)]
mod testing;
mod write;

use std::io::{BufReader, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use args::{Command, Input};
use merge::{Merger, Options, Stats};
use output::Output;

fn main() -> ExitCode {
    match args::parse(std::env::args_os().skip(1)) {
        Ok(Command::Help) => print(args::USAGE),
        Ok(Command::Version) => print(concat!("pdfmerge ", env!("CARGO_PKG_VERSION"), "\n")),
        Ok(Command::Merge { output, inputs, classic, quiet }) => {
            let start = Instant::now();
            match merge_files(&output, &inputs, Options { classic }) {
                Ok(stats) => {
                    if !quiet {
                        eprintln!("{}", summary(stats, start.elapsed()));
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("pdfmerge: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(error) => {
            eprintln!("pdfmerge: {error}\n\n{}", args::USAGE);
            ExitCode::from(2)
        }
    }
}

fn print(text: &str) -> ExitCode {
    match std::io::stdout().write_all(text.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn merge_files(target: &Path, inputs: &[Input], options: Options) -> Result<Stats, String> {
    let failed = |e| format!("{}: {e}", target.display());
    let mut output = Output::create(target).map_err(failed)?;
    let mut merger = Merger::new(options);
    let mut add = |name: &str, data: &[u8]| -> Result<(), String> {
        merger.add(data).map_err(|e| format!("{name}: {e}"))?;
        for warning in merger.take_warnings() {
            eprintln!("pdfmerge: {name}: {warning}");
        }
        output.write(&merger.drain()).map_err(failed)
    };
    for input in inputs {
        match input {
            Input::File(path) => {
                let name = path.display().to_string();
                add(&name, &std::fs::read(path).map_err(|e| format!("{name}: {e}"))?)?;
            }
            Input::Stdin => {
                let mut stdin = BufReader::new(std::io::stdin().lock());
                let mut data = Vec::new();
                let mut count = 0;
                while framed::read_next(&mut stdin, &mut data)? {
                    count += 1;
                    add(&format!("Datei {count} der Standardeingabe"), &data)?;
                }
                if count == 0 {
                    return Err("Standardeingabe enthält keine Dateien".into());
                }
            }
        }
    }
    merger.finish().map_err(|e| e.to_string())?;
    output.write(&merger.drain()).map_err(failed)?;
    output.commit().map_err(failed)?;
    Ok(merger.stats())
}

fn summary(s: Stats, elapsed: Duration) -> String {
    let megabytes = |bytes: u64| format!("{} MB", decimal(bytes as f64 / 1e6));
    format!(
        "{} Dateien, {} Seiten: {} -> {} in {} s, {} von {} Streams behalten",
        s.files,
        s.pages,
        megabytes(s.bytes_in),
        megabytes(s.bytes_out),
        decimal(elapsed.as_secs_f64()),
        s.streams_kept,
        s.streams_seen,
    )
}

fn decimal(number: f64) -> String {
    format!("{number:.1}").replace('.', ",")
}

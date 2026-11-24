//! Argument parsing for the project-map tool.

use anyhow::{bail, Context, Result};

/// Arguments, parsed by hand: the tool has four flags and no third-party CLI.
pub(crate) struct Args {
    pub(crate) stdout: bool,
    pub(crate) check: bool,
    pub(crate) doc: Option<String>,
    pub(crate) out: Option<String>,
}

pub(crate) fn parse_args() -> Result<Args> {
    let mut args = Args {
        stdout: false,
        check: false,
        doc: None,
        out: None,
    };
    let mut rest = std::env::args().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--stdout" => args.stdout = true,
            "--check" => args.check = true,
            "--doc" => args.doc = Some(rest.next().context("--doc needs a path")?),
            "--out" => args.out = Some(rest.next().context("--out needs a path")?),
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => bail!("unknown argument '{other}' (try --help)"),
        }
    }
    Ok(args)
}

pub(crate) fn print_help() {
    println!(
        "project-map: build the map, check citations\n\
         \n\
         ./project-map/generate                  write the artifact\n\
         ./project-map/generate --stdout         write the artifact to stdout instead\n\
         ./project-map/generate --check          validate citations in the doc, exit 1 on a bad one\n\
         ./project-map/generate --doc PATH       check a different document\n\
         ./project-map/generate --out PATH       write the artifact somewhere else"
    );
}

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use zenkumo_core::{Drive, Entry, InitOptions, KdfCost};

/// Zenkumo: one encrypted drive pooled from many cloud Storage Accounts.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Folder holding this Zenkumo Instance's Catalog.
    /// Defaults to the `ZENKUMO_HOME` environment variable, then the platform data folder.
    #[arg(long, global = true)]
    home: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a new Virtual Drive, protected by a Passphrase.
    Init {
        /// Folder the local-directory Provider stores blobs in.
        #[arg(long)]
        local_dir: PathBuf,
    },
    /// Upload a local file (or `-` for stdin) to a path on the drive.
    Put { source: PathBuf, path: String },
    /// Download a file from the drive to a local file (or `-` for stdout).
    Get { path: String, destination: PathBuf },
    /// List a folder.
    Ls {
        #[arg(default_value = "/")]
        path: String,
    },
    /// Move or rename a file or folder.
    Mv { from: String, to: String },
    /// Delete a file, or a folder and everything in it.
    Rm { path: String },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zenkumo: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let home = home(cli.home)?;
    if let Command::Init { local_dir } = cli.command {
        let passphrase = new_passphrase()?;
        Drive::init(
            &home,
            &InitOptions {
                passphrase,
                local_dir,
                kdf: KdfCost::Interactive,
            },
        )?;
        println!("Created a Virtual Drive in {}", home.display());
        return Ok(());
    }

    let mut drive = Drive::open(&home, &passphrase("Passphrase: ")?)?;
    match cli.command {
        Command::Init { .. } => unreachable!("handled above"),
        Command::Put { source, path } => {
            if source == Path::new("-") {
                drive.put(&path, io::stdin().lock())?;
            } else {
                let file = File::open(&source)
                    .with_context(|| format!("cannot open {}", source.display()))?;
                drive.put(&path, BufReader::new(file))?;
            }
        }
        Command::Get { path, destination } => get(&drive, &path, &destination)?,
        Command::Ls { path } => {
            let mut out = io::stdout().lock();
            for entry in drive.list(&path)? {
                match entry {
                    Entry::Folder { name } => writeln!(out, "{name}/")?,
                    Entry::File { name, size } => writeln!(out, "{name}\t{size}")?,
                }
            }
        }
        Command::Mv { from, to } => drive.mv(&from, &to)?,
        Command::Rm { path } => drive.rm(&path)?,
    }
    Ok(())
}

/// Downloads into a temporary file next to the destination and renames it
/// into place, so a failed Get never leaves a partial file behind.
fn get(drive: &Drive, path: &str, destination: &Path) -> Result<()> {
    if destination == Path::new("-") {
        drive.get(path, io::stdout().lock())?;
        return Ok(());
    }
    let name = destination
        .file_name()
        .context("destination has no file name")?;
    let mut partial_name = name.to_os_string();
    partial_name.push(".zenkumo-partial");
    let partial = destination.with_file_name(partial_name);
    let result = File::create(&partial)
        .with_context(|| format!("cannot create {}", partial.display()))
        .and_then(|file| {
            let mut out = BufWriter::new(file);
            drive.get(path, &mut out)?;
            out.into_inner()?.sync_all()?;
            Ok(())
        })
        .and_then(|()| Ok(fs::rename(&partial, destination)?));
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

fn home(flag: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(home) = flag.or_else(|| std::env::var_os("ZENKUMO_HOME").map(PathBuf::from)) {
        return Ok(home);
    }
    Ok(dirs::data_dir()
        .context("cannot find a data folder; pass --home")?
        .join("zenkumo"))
}

fn passphrase(prompt: &str) -> Result<String> {
    if let Ok(p) = std::env::var("ZENKUMO_PASSPHRASE") {
        return Ok(p);
    }
    Ok(rpassword::prompt_password(prompt)?)
}

fn new_passphrase() -> Result<String> {
    if let Ok(p) = std::env::var("ZENKUMO_PASSPHRASE") {
        return Ok(p);
    }
    eprintln!("Choose a Passphrase. If you forget it, the drive cannot be recovered.");
    let first = rpassword::prompt_password("New Passphrase: ")?;
    if first.is_empty() {
        bail!("the Passphrase cannot be empty");
    }
    if rpassword::prompt_password("Repeat Passphrase: ")? != first {
        bail!("the Passphrases do not match");
    }
    Ok(first)
}

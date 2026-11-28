use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, IsTerminal, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use zenkumo_core::{
    BotToken, DeviceToken, Drive, Entry, InitOptions, KdfCost, LocalWriteLock, Login,
    ReplicationFactor, RestoreOptions, StorageAccountState,
};
use zenkumo_instance::admin::{self, Admin, CapEdit, Done};
use zenkumo_instance::{Client, Status};

/// Zenkumo: one encrypted drive pooled from many cloud Storage Accounts.
#[derive(Parser)]
#[command(name = "zenkumo", version)]
struct Cli {
    /// Folder holding this Zenkumo Instance's Catalog.
    /// Defaults to the `ZENKUMO_HOME` environment variable, then the platform data folder.
    #[arg(long, global = true)]
    home: Option<PathBuf>,
    /// URL of the Zenkumo Instance to work with from this Device, instead
    /// of the drive in the home folder. The Device Token is read from the
    /// `ZENKUMO_DEVICE_TOKEN` environment variable, or asked for.
    #[arg(long, global = true, env = "ZENKUMO_INSTANCE")]
    instance: Option<String>,
    /// Use plain HTTP beyond this machine: to serve on such an address, or
    /// to reach an Instance at an `http://` URL. Without TLS from a reverse
    /// proxy or a private network such as Tailscale, anyone on the way can
    /// read the files, the Device Token and the Passphrase.
    #[arg(
        long,
        global = true,
        env = "ZENKUMO_ALLOW_PLAIN_HTTP",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    allow_plain_http: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a new, empty Virtual Drive, protected by a Passphrase.
    Init {
        /// How many Replicas, on distinct Storage Accounts, every Chunk gets.
        #[arg(long, default_value_t = ReplicationFactor::DEFAULT)]
        replication_factor: ReplicationFactor,
    },
    /// Rebuild the Virtual Drive here after its Catalog was lost, from the
    /// Catalog Snapshot on any one of its Storage Accounts. This machine
    /// then takes over every Storage Account.
    Restore {
        provider: ProviderKind,
        #[command(flatten)]
        login: LoginArgs,
    },
    /// Store a fresh Catalog Snapshot on every Storage Account. Zenkumo does
    /// this after every change; run it when that failed.
    Snapshot,
    /// Show or change the drive's settings.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Manage the Passphrase that unlocks the drive.
    #[command(subcommand)]
    Passphrase(PassphraseCommand),
    /// Manage the Storage Accounts the drive stores its data on.
    #[command(subcommand)]
    Account(AccountCommand),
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
    /// Show the drive's health: the Replication Factor and how many files
    /// are Under-replicated.
    Status,
    /// Check that every Replica still exists and is intact. Missing or
    /// corrupt ones are dropped; run `repair` afterwards.
    Scrub,
    /// Make new Replicas until every Chunk meets the Replication Factor, and
    /// remove extras. Exits with an error while files stay Under-replicated.
    Repair,
    /// Run this Zenkumo Instance as a service that Devices reach over the
    /// network. It starts locked: unlock it from a Device with `zenkumo unlock`.
    Serve {
        /// Address to listen on.
        #[arg(long, default_value = "127.0.0.1:7878")]
        listen: SocketAddr,
        /// Unlock at startup with the Passphrase in this file, with no
        /// Device needed. Whoever takes the box then has every file.
        #[arg(long, env = "ZENKUMO_PASSPHRASE_FILE")]
        passphrase_file: Option<PathBuf>,
        /// How often to Scrub while unlocked, like 7d or 12h.
        #[arg(long, value_parser = parse_duration, default_value = "7d")]
        scrub_every: Duration,
        /// How often to retry Unavailable Storage Accounts, see whether
        /// Scrub is due, and Repair what is Under-replicated.
        #[arg(long, value_parser = parse_duration, default_value = "5m")]
        check_every: Duration,
    },
    /// Unlock the Instance with the Passphrase, from a Device.
    Unlock,
    /// Manage the Devices allowed to reach this Instance.
    #[command(subcommand)]
    Device(DeviceCommand),
}

#[derive(Subcommand)]
enum DeviceCommand {
    /// Allow a new Device, and show its Device Token once.
    Add { name: String },
    /// List the Devices allowed to reach this Instance.
    Ls,
    /// Shut out a Device at once. Every other Device keeps its access.
    Revoke { name: String },
}

#[derive(Subcommand)]
enum PassphraseCommand {
    /// Lock the drive under a new Passphrase. Nothing stored is re-uploaded;
    /// the old Passphrase stops working, including on Catalog Snapshots.
    Change,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Show the Replication Factor, or set it for new uploads. Existing
    /// files keep their Replicas until Repair runs.
    ReplicationFactor { factor: Option<ReplicationFactor> },
}

#[derive(Subcommand)]
enum AccountCommand {
    /// Add a Storage Account.
    Add {
        name: String,
        provider: ProviderKind,
        #[command(flatten)]
        login: LoginArgs,
        /// Most Zenkumo may store here, like 15GB or 512MiB.
        #[arg(long, value_parser = parse_size)]
        cap: Option<u64>,
        /// Space to leave free for your own use of the account.
        #[arg(long, value_parser = parse_size, default_value = "0")]
        reserve: u64,
        /// Take the account over from the Zenkumo Instance that owns it.
        /// That Instance can no longer write to it.
        #[arg(long)]
        take_over: bool,
    },
    /// List Storage Accounts with their state and usage.
    Ls,
    /// Change a Storage Account's settings.
    Edit {
        name: String,
        /// New name.
        #[arg(long = "name")]
        new_name: Option<String>,
        #[command(flatten)]
        login: LoginArgs,
        #[arg(long, value_parser = parse_size, conflicts_with = "no_cap")]
        cap: Option<u64>,
        /// Remove the Capacity Cap.
        #[arg(long)]
        no_cap: bool,
        #[arg(long, value_parser = parse_size)]
        reserve: Option<u64>,
    },
    /// Remove a Storage Account, first Draining it: every Replica it holds
    /// is moved onto the other Storage Accounts. Refused if they lack the
    /// Room.
    Rm {
        name: String,
        /// Remove it at once without Draining, leaving its files
        /// Under-replicated until `zenkumo repair`.
        #[arg(long)]
        force: bool,
    },
    /// Declare a Storage Account permanently gone (banned, deleted, wiped).
    /// Its Replicas stop counting at once. This cannot be undone.
    Lost {
        name: String,
        /// Confirm that the account is gone for good.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ProviderKind {
    /// A folder on this machine.
    LocalDir,
    /// A bot posting into a channel of a Discord server you own. The bot
    /// token is read from the `ZENKUMO_DISCORD_TOKEN` environment variable, or asked for.
    Discord,
}

#[derive(Args)]
struct LoginArgs {
    /// Folder for the local-dir Provider.
    #[arg(long)]
    path: Option<PathBuf>,
    /// The Discord channel's ID. The bot needs permission there to view
    /// the channel, send messages, attach files, read message history and
    /// pin messages.
    #[arg(long, conflicts_with = "path")]
    channel: Option<String>,
}

impl LoginArgs {
    fn login(&self, provider: ProviderKind) -> Result<Login> {
        match provider {
            ProviderKind::LocalDir => Ok(Login::LocalDir {
                path: self.path.clone().context("local-dir needs --path")?,
            }),
            ProviderKind::Discord => {
                let channel = self.channel.clone().context("discord needs --channel")?;
                let token = secret("Discord bot token", DISCORD_TOKEN_ENV)?;
                Ok(Login::discord(BotToken(token), channel))
            }
        }
    }

    /// Which Provider the given options are a login for, if any.
    fn provider(&self) -> Option<ProviderKind> {
        if self.path.is_some() {
            Some(ProviderKind::LocalDir)
        } else if self.channel.is_some() {
            Some(ProviderKind::Discord)
        } else {
            None
        }
    }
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
    if let Some(url) = cli.instance {
        return on_instance(&url, cli.allow_plain_http, &cli.command);
    }
    let home = home(cli.home)?;
    if let Command::Serve {
        listen,
        passphrase_file,
        scrub_every,
        check_every,
    } = cli.command
    {
        let options = zenkumo_instance::Options {
            passphrase: None,
            scrub_every,
            check_every,
        };
        return serve(
            &home,
            listen,
            cli.allow_plain_http,
            passphrase_file.as_deref(),
            options,
        );
    }
    if let Command::Unlock = cli.command {
        bail!("`unlock` works on an Instance: pass --instance or set ZENKUMO_INSTANCE");
    }
    // While an Instance serves this home, it is the only writer; local
    // writers take turns (#88).
    let _writing = writes(&cli.command)
        .then(|| {
            LocalWriteLock::claim(&home, || {
                eprintln!(
                    "zenkumo: waiting for another zenkumo command to finish writing to this drive"
                );
            })
        })
        .transpose()?;
    if let Command::Init { replication_factor } = cli.command {
        let passphrase = new_passphrase(PASSPHRASE_ENV)?;
        Drive::init(
            &home,
            &InitOptions {
                passphrase,
                kdf: KdfCost::Interactive,
                replication_factor,
            },
        )?;
        println!("Created a Virtual Drive in {}", home.display());
        println!("Add a Storage Account with `zenkumo account add` to start storing files.");
        return Ok(());
    }

    if let Command::Restore { provider, login } = cli.command {
        return restore(&home, provider, &login);
    }

    let mut drive = Drive::open(&home, &passphrase("Passphrase: ")?)?;
    let result = command(&mut drive, cli.command);
    warn_of_snapshot_problem(&drive);
    result
}

/// Whether `command` changes the drive, rather than only reading it.
fn writes(command: &Command) -> bool {
    match command {
        Command::Ls { .. }
        | Command::Get { .. }
        | Command::Status
        | Command::Config(ConfigCommand::ReplicationFactor { factor: None })
        | Command::Account(AccountCommand::Ls)
        | Command::Device(DeviceCommand::Ls) => false,
        Command::Init { .. }
        | Command::Restore { .. }
        | Command::Snapshot
        | Command::Config(ConfigCommand::ReplicationFactor { factor: Some(_) })
        | Command::Passphrase(_)
        | Command::Account(_)
        | Command::Put { .. }
        | Command::Mv { .. }
        | Command::Rm { .. }
        | Command::Scrub
        | Command::Repair
        | Command::Device(_) => true,
        Command::Serve { .. } | Command::Unlock => unreachable!("handled before"),
    }
}

/// Runs `command` on the Instance at `url`, from this Device.
fn on_instance(url: &str, allow_plain_http: bool, command: &Command) -> Result<()> {
    // A wrong URL fails before the Device Token is asked for.
    Client::check_url(url, allow_plain_http)?;
    let token = secret("Device Token", DEVICE_TOKEN_ENV)?;
    let instance = Client::new(url, DeviceToken::new(token), allow_plain_http)?;
    if let Some(request) = admin_request(command)? {
        return print_done(instance.admin(&request)?);
    }
    match command {
        Command::Unlock => {
            instance.unlock(&passphrase("Passphrase: ")?)?;
            println!("Unlocked the Instance at {url}.");
        }
        Command::Device(DeviceCommand::Add { name }) => {
            print_new_device(name, &instance.add_device(name)?);
        }
        Command::Device(DeviceCommand::Ls) => {
            for name in instance.devices()? {
                println!("{name}");
            }
        }
        Command::Device(DeviceCommand::Revoke { name }) => {
            instance.revoke_device(name)?;
            println!("Revoked Device {name}.");
        }
        Command::Status => print_status(&instance.status()?),
        Command::Put { .. }
        | Command::Get { .. }
        | Command::Ls { .. }
        | Command::Mv { .. }
        | Command::Rm { .. } => bail!(
            "reach the files on an Instance over WebDAV at {url}/dav, signing in with the Device Token as the password; or unset ZENKUMO_INSTANCE to use the drive on this machine"
        ),
        _ => bail!(
            "this command does not work on an Instance; unset ZENKUMO_INSTANCE to use the drive on this machine"
        ),
    }
    Ok(())
}

fn serve(
    home: &Path,
    listen: SocketAddr,
    allow_plain_http: bool,
    passphrase_file: Option<&Path>,
    mut options: zenkumo_instance::Options,
) -> Result<()> {
    if !listen.ip().is_loopback() && !allow_plain_http {
        bail!(
            "{listen} is reachable beyond this machine, and the Instance serves plain HTTP; put TLS in front of it (a reverse proxy, or a private network such as Tailscale) and pass --allow-plain-http, or listen on 127.0.0.1"
        );
    }
    options.passphrase = passphrase_file
        .map(|file| {
            eprintln!(
                "zenkumo: warning: unlocking unattended from {}; whoever steals this box can read every file",
                file.display()
            );
            let text = std::fs::read_to_string(file)
                .with_context(|| format!("cannot read the Passphrase from {}", file.display()))?;
            anyhow::Ok(text.trim_end_matches(['\n', '\r']).to_owned())
        })
        .transpose()?;
    let listener =
        TcpListener::bind(listen).with_context(|| format!("cannot listen on {listen}"))?;
    let addr = listener.local_addr()?;
    // Only once the home is claimed, so whoever waits for this line finds
    // it served (#93).
    zenkumo_instance::serve(home, listener, &options, || {
        println!("Listening on http://{addr}");
        io::stdout().flush()
    })?;
    Ok(())
}

fn restore(home: &Path, provider: ProviderKind, login: &LoginArgs) -> Result<()> {
    let options = RestoreOptions {
        passphrase: passphrase("Passphrase: ")?,
        login: login.login(provider)?,
    };
    let (drive, report) = Drive::restore(home, &options)?;
    println!("Restored the Virtual Drive into {}", home.display());
    if report.snapshots_skipped > 0 {
        println!(
            "Skipped {} unreadable Catalog Snapshot(s).",
            report.snapshots_skipped
        );
    }
    if !report.not_taken_over.is_empty() {
        println!(
            "Not yet taken over (Unavailable): {}. Each is taken over the next time it can be reached.",
            report.not_taken_over.join(", ")
        );
    }
    warn_of_snapshot_problem(&drive);
    Ok(())
}

fn print_new_device(name: &str, token: &DeviceToken) {
    println!("Added Device {name}.");
    println!("Device Token: {}", token.expose());
    println!("Keep it secret: it is shown only this once.");
}

fn warn_of_snapshot_problem(drive: &Drive) {
    if let Some(problem) = drive.snapshot_problem() {
        eprintln!("zenkumo: warning: {problem}");
    }
}

fn command(drive: &mut Drive, command: Command) -> Result<()> {
    if let Some(request) = admin_request(&command)? {
        return print_done(admin::run(drive, request)?);
    }
    match command {
        Command::Init { .. }
        | Command::Restore { .. }
        | Command::Serve { .. }
        | Command::Unlock => {
            unreachable!("handled before opening")
        }
        Command::Device(DeviceCommand::Add { name }) => {
            print_new_device(&name, &drive.add_device(&name)?);
        }
        Command::Device(DeviceCommand::Ls) => {
            for name in drive.devices()? {
                println!("{name}");
            }
        }
        Command::Device(DeviceCommand::Revoke { name }) => {
            drive.revoke_device(&name)?;
            println!("Revoked Device {name}.");
        }
        Command::Snapshot
        | Command::Config(_)
        | Command::Account(_)
        | Command::Passphrase(_)
        | Command::Scrub
        | Command::Repair => unreachable!("administration, run above"),
        Command::Put { source, path } => {
            if source == Path::new("-") {
                drive.put(&path, io::stdin().lock())?;
            } else {
                let file = File::open(&source)
                    .with_context(|| format!("cannot open {}", source.display()))?;
                drive.put(&path, BufReader::new(file))?;
            }
        }
        Command::Get { path, destination } => get(drive, &path, &destination)?,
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
        Command::Status => print_status(&Status {
            replication_factor: drive.replication_factor()?.get(),
            under_replicated_files: drive.under_replicated_files()?,
            last_scrub: drive.last_scrub()?,
        }),
    }
    Ok(())
}

/// The administration request `command` is, if it is one, with whatever
/// the user has to enter asked for here. Run on this machine's drive or
/// sent to the Instance, it gives the same result.
fn admin_request(command: &Command) -> Result<Option<Admin>> {
    Ok(Some(match command {
        Command::Snapshot => Admin::Snapshot,
        Command::Config(ConfigCommand::ReplicationFactor { factor: None }) => {
            Admin::ReplicationFactor
        }
        Command::Config(ConfigCommand::ReplicationFactor {
            factor: Some(factor),
        }) => Admin::SetReplicationFactor { factor: *factor },
        Command::Passphrase(PassphraseCommand::Change) => Admin::ChangePassphrase {
            current: passphrase("Current Passphrase: ")?,
            passphrase: new_passphrase(NEW_PASSPHRASE_ENV)?,
        },
        Command::Account(AccountCommand::Add {
            name,
            provider,
            login,
            cap,
            reserve,
            take_over,
        }) => Admin::AddAccount {
            name: name.clone(),
            login: login.login(*provider)?,
            cap: *cap,
            reserve: *reserve,
            take_over: *take_over,
        },
        Command::Account(AccountCommand::Ls) => Admin::Accounts,
        Command::Account(AccountCommand::Edit {
            name,
            new_name,
            login,
            cap,
            no_cap,
            reserve,
        }) => Admin::EditAccount {
            name: name.clone(),
            new_name: new_name.clone(),
            login: login.provider().map(|p| login.login(p)).transpose()?,
            cap: match (cap, no_cap) {
                (_, true) => CapEdit::Remove,
                (Some(cap), false) => CapEdit::Set(*cap),
                (None, false) => CapEdit::Keep,
            },
            reserve: *reserve,
        },
        Command::Account(AccountCommand::Rm { name, force }) => Admin::RemoveAccount {
            name: name.clone(),
            force: *force,
        },
        Command::Account(AccountCommand::Lost { name, yes }) => {
            if !yes {
                bail!(
                    "marking {name} Lost cannot be undone; pass --yes if it is gone for good. Its Replicas stop counting at once."
                );
            }
            Admin::MarkLost { name: name.clone() }
        }
        Command::Scrub => Admin::Scrub,
        Command::Repair => Admin::Repair,
        _ => return Ok(None),
    }))
}

fn print_done(done: Done) -> Result<()> {
    match done {
        Done::Changed => {}
        Done::Snapshot => println!("Stored a Catalog Snapshot on every Storage Account."),
        Done::PassphraseChanged => println!("Changed the Passphrase."),
        Done::ReplicationFactor { factor } => println!("{factor}"),
        Done::Accounts { accounts } => {
            let mut out = io::stdout().lock();
            writeln!(out, "NAME\tPROVIDER\tSTATE\tUSED\tROOM\tRESERVE\tREPLICAS")?;
            for a in accounts {
                let state = match a.state {
                    StorageAccountState::Available => "available",
                    StorageAccountState::Full => "full",
                    StorageAccountState::Unavailable => "unavailable",
                    StorageAccountState::TakenOver => "taken over",
                    StorageAccountState::Lost => "lost",
                };
                let room = a.room.map_or_else(|| "unlimited".into(), human_size);
                writeln!(
                    out,
                    "{}\t{}\t{state}\t{}\t{room}\t{}\t{}",
                    a.name,
                    a.provider,
                    human_size(a.used_bytes),
                    human_size(a.reserve),
                    a.replicas
                )?;
            }
        }
        Done::Removed { name, report } => {
            if report.replicas_added > 0 {
                println!("Moved {} Replica(s) off {name}.", report.replicas_added);
            }
            println!("Storage Account {name} removed.");
            if report.owner_marker_left {
                println!(
                    "Its Owner Marker could not be deleted; another Zenkumo Instance will need --take-over to add it."
                );
            }
            if report.blobs_left > 0 {
                println!(
                    "{} blob(s) were left on its storage; delete them there by hand if you no longer need them.",
                    report.blobs_left
                );
            }
            print_under_replicated(report.under_replicated_files);
        }
        Done::MarkedLost {
            name,
            under_replicated_files,
        } => {
            println!("Storage Account {name} is Lost.");
            print_under_replicated(under_replicated_files);
        }
        Done::Scrubbed { report } => {
            println!(
                "Checked {} Replica(s): {} missing, {} corrupt, {} skipped (Storage Account Unavailable).",
                report.checked, report.missing, report.corrupt, report.skipped
            );
            print_under_replicated(report.under_replicated_files);
        }
        Done::Repaired { report } => {
            println!(
                "Added {} Replica(s), removed {}.",
                report.replicas_added, report.replicas_removed
            );
            match report.under_replicated_files {
                0 => println!("Every file meets the Replication Factor."),
                n => bail!(
                    "{n} file(s) still Under-replicated; add Storage Accounts or free up Room, then run `zenkumo repair` again"
                ),
            }
        }
    }
    Ok(())
}

fn print_status(status: &Status) {
    println!("Replication Factor: {}", status.replication_factor);
    println!("Under-replicated files: {}", status.under_replicated_files);
    match &status.last_scrub {
        None => println!("Last Scrub: never"),
        Some(last) => {
            let r = &last.report;
            println!(
                "Last Scrub: {}: checked {} Replica(s): {} missing, {} corrupt, {} skipped.",
                ago(last.at),
                r.checked,
                r.missing,
                r.corrupt,
                r.skipped
            );
        }
    }
}

/// How long ago `at` was, roughly, like `3 hours ago`.
fn ago(at: SystemTime) -> String {
    let secs = at.elapsed().map_or(0, |d| d.as_secs());
    let (n, unit) = match secs {
        0..60 => return "just now".to_owned(),
        60..3600 => (secs / 60, "minute"),
        3600..86_400 => (secs / 3600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn print_under_replicated(files: u64) {
    if files > 0 {
        println!("{files} file(s) Under-replicated; run `zenkumo repair`.");
    }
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

/// Parses sizes like `512`, `15GB` (powers of 1000) or `512MiB` (powers of
/// 1024). Fractions are allowed: `1.5TB`.
fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let multiplier: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "kb" => 1000,
        "mb" => 1000u64.pow(2),
        "gb" => 1000u64.pow(3),
        "tb" => 1000u64.pow(4),
        "kib" => 1 << 10,
        "mib" => 1 << 20,
        "gib" => 1 << 30,
        "tib" => 1 << 40,
        _ => {
            return Err(format!(
                "unknown size unit {unit:?}; use B, KB, MB, GB, TB or KiB, MiB, GiB, TiB"
            ));
        }
    };
    let invalid = || format!("{text:?} is not a size, like 15GB or 512MiB");
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if whole.is_empty() && fraction.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
        || fraction.len() > 12
    {
        return Err(invalid());
    }
    let whole: u128 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| invalid())?
    };
    let fraction_value: u128 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().map_err(|_| invalid())?
    };
    let fraction_scale = 10u128.pow(u32::try_from(fraction.len()).map_err(|_| invalid())?);
    // Rounded down to whole bytes.
    let bytes =
        whole * u128::from(multiplier) + fraction_value * u128::from(multiplier) / fraction_scale;
    u64::try_from(bytes).map_err(|_| invalid())
}

/// Parses durations like `45s`, `5m`, `12h`, `7d` or `2w`.
fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let invalid = || format!("{text:?} is not a duration, like 30s, 5m, 12h or 7d");
    let n: u64 = number.parse().map_err(|_| invalid())?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 7 * 86_400,
        _ => return Err(invalid()),
    };
    if n == 0 {
        return Err(format!("{text:?} is too short; it must be more than 0"));
    }
    n.checked_mul(seconds)
        .map(Duration::from_secs)
        .ok_or_else(invalid)
}

/// Formats bytes with decimal units: `46 B`, `2.0 kB`, `1.5 MB`.
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut unit = 0;
    let mut scaled = bytes;
    while scaled >= 1_000_000 && unit + 1 < UNITS.len() {
        scaled /= 1000;
        unit += 1;
    }
    // scaled is now in [1000, 1_000_000) of the next unit down; show one
    // decimal place.
    format!("{}.{} {}", scaled / 1000, scaled % 1000 / 100, UNITS[unit])
}

fn home(flag: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(home) = flag.or_else(|| std::env::var_os("ZENKUMO_HOME").map(PathBuf::from)) {
        return Ok(home);
    }
    Ok(dirs::data_dir()
        .context("cannot find a data folder; pass --home")?
        .join("zenkumo"))
}

/// Gives the Passphrase without a prompt, for scripts and tests.
const PASSPHRASE_ENV: &str = "ZENKUMO_PASSPHRASE";
/// Gives the Discord bot token without a prompt, keeping it out of the
/// shell's history.
const DISCORD_TOKEN_ENV: &str = "ZENKUMO_DISCORD_TOKEN";
/// Gives this Device's Device Token without a prompt.
const DEVICE_TOKEN_ENV: &str = "ZENKUMO_DEVICE_TOKEN";
/// Gives the new Passphrase for `passphrase change` without a prompt.
const NEW_PASSPHRASE_ENV: &str = "ZENKUMO_NEW_PASSPHRASE";

fn passphrase(prompt: &str) -> Result<String> {
    if let Ok(p) = std::env::var(PASSPHRASE_ENV) {
        return Ok(p);
    }
    ask(prompt, "the Passphrase", PASSPHRASE_ENV)
}

/// The secret `what` from the environment variable `env`, or else asked for.
fn secret(what: &str, env: &str) -> Result<String> {
    if let Ok(s) = std::env::var(env) {
        return Ok(s);
    }
    ask(&format!("{what}: "), &format!("the {what}"), env)
}

/// Asks for a secret on the terminal. With no terminal to show the
/// question on, as in a script, it fails at once rather than wait for an
/// answer no one will give (#101): on Windows the question would go to a
/// console no one is watching.
fn ask(prompt: &str, what: &str, env: &str) -> Result<String> {
    if !io::stderr().is_terminal() {
        bail!("{what} is needed and there is no terminal to ask for it on; set {env}");
    }
    Ok(rpassword::prompt_password(prompt)?)
}

/// Asks for a Passphrase twice, unless the environment variable `env`
/// gives it.
fn new_passphrase(env: &str) -> Result<String> {
    if let Ok(p) = std::env::var(env) {
        return Ok(p);
    }
    eprintln!("Choose a Passphrase. If you forget it, the drive cannot be recovered.");
    let first = ask("New Passphrase: ", "a new Passphrase", env)?;
    if first.is_empty() {
        bail!("the Passphrase cannot be empty");
    }
    if ask("Repeat Passphrase: ", "a new Passphrase", env)? != first {
        bail!("the Passphrases do not match");
    }
    Ok(first)
}

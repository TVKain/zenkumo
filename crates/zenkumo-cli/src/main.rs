use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, IsTerminal, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use zenkumo_core::{
    BotToken, Drive, Entry, InitOptions, KdfCost, LocalWriteLock, LockedDrive, Login,
    ReplicationFactor, RestoreOptions, SignInSecret, StorageAccountState,
};
use zenkumo_instance::admin::{self, Admin, CapEdit, Done};
use zenkumo_instance::{
    Client, ClientError, RefusalKind, SetupDetails, SignInDetails, Status, Upkeep, UpkeepJob,
};

mod install;
mod keychain;

/// Zenkumo: one encrypted drive pooled from many cloud Storage Accounts.
#[derive(Parser)]
#[command(name = "zenkumo", version)]
struct Cli {
    /// Folder holding this Zenkumo Instance's Catalog.
    /// Defaults to the `ZENKUMO_HOME` environment variable, then the platform data folder.
    #[arg(long, global = true)]
    home: Option<PathBuf>,
    /// URL of the Zenkumo Instance to work with from this machine, instead
    /// of the drive in the home folder. Sign in to it with `zenkumo login`;
    /// scripts give the Sign-in secret in `ZENKUMO_TOKEN` instead.
    #[arg(long, global = true, env = "ZENKUMO_INSTANCE")]
    instance: Option<String>,
    /// Use plain HTTP beyond this machine: to serve on such an address, or
    /// to reach an Instance at an `http://` URL. Without TLS from a reverse
    /// proxy or a private network such as Tailscale, anyone on the way can
    /// read the files, the Sign-in secret, Passwords and the Passphrase.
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
    /// Run this Zenkumo Instance as a service that signed-in machines reach
    /// over the network. A new one has no drive until its Owner is made
    /// with `zenkumo setup`. It starts locked, unlocked with `zenkumo
    /// unlock`, unless its Owner chose to have it unlock itself.
    Serve {
        /// Address to listen on.
        #[arg(long, default_value = "127.0.0.1:7878")]
        listen: SocketAddr,
        /// How often to Scrub while unlocked, like 7d or 12h.
        #[arg(long, value_parser = parse_duration, default_value = "7d")]
        scrub_every: Duration,
        /// How often to retry Unavailable Storage Accounts, see whether
        /// Scrub is due, and Repair what is Under-replicated.
        #[arg(long, value_parser = parse_duration, default_value = "5m")]
        check_every: Duration,
    },
    /// Unlock the Instance with the Passphrase, from a signed-in machine.
    Unlock,
    /// Make a new Instance's Owner with the one-time Setup Code it logged,
    /// choosing a name, a Password and the Passphrase that creates the
    /// drive, and sign in on this machine.
    Setup(SetupArgs),
    /// Sign in to the Instance with your name and Password, keeping the
    /// Sign-in in this machine's keychain.
    Login(SignInArgs),
    /// Sign this machine out of the Instance, and forget its Sign-in.
    Logout,
    /// Manage the Users who sign in to this Instance.
    #[command(subcommand)]
    User(UserCommand),
    /// Your Password.
    #[command(subcommand)]
    Password(PasswordCommand),
    /// The machines a User is signed in on.
    #[command(subcommand)]
    SignIn(SignInCommand),
    /// The App Passwords file managers and other WebDAV clients sign in
    /// with, alongside the User's name.
    #[command(subcommand)]
    AppPassword(AppPasswordCommand),
    /// Install this Zenkumo on this box as a systemd service, or upgrade
    /// the one installed, keeping its Instance folder. Says the address,
    /// and the Setup Code while the Instance has no Owner.
    Install(InstallArgs),
    /// Stop and remove the service `zenkumo install` set up, and its
    /// binary. The Instance folder is kept, unless --purge.
    Uninstall(UninstallArgs),
}

#[derive(Args)]
struct UninstallArgs {
    /// Remove a service of your own instead of the system one.
    #[arg(long)]
    user: bool,
    /// Remove the Instance folder too, after you type its path. The files
    /// on the Storage Accounts stay, and can then be brought back only
    /// with `zenkumo restore` and the Passphrase.
    #[arg(long)]
    purge: bool,
}

#[derive(Args)]
struct InstallArgs {
    /// Install a service of your own instead of a system one: no sudo,
    /// but it runs only while you're logged in unless lingering is on.
    #[arg(long)]
    user: bool,
    /// Address to listen on. Defaults to 127.0.0.1:7878, or this box's
    /// Tailscale address if you agree to it.
    #[arg(long)]
    listen: Option<SocketAddr>,
    /// Don't ask: upgrade, and keep the defaults otherwise.
    #[arg(long, short)]
    yes: bool,
}

#[derive(Args)]
struct SetupArgs {
    #[command(flatten)]
    sign_in: SignInArgs,
    /// Keep the Passphrase on the Instance so it unlocks itself at every
    /// start. Anyone who takes the computer it runs on gets every file.
    #[arg(long)]
    unlock_automatically: bool,
}

#[derive(Args)]
struct SignInArgs {
    /// Your name; asked for if not given.
    #[arg(long)]
    user: Option<String>,
    /// What to call this machine on your list of Sign-ins; its host name
    /// if not given.
    #[arg(long)]
    machine: Option<String>,
    /// Print the Sign-in secret instead of keeping it, for a script to
    /// give in `ZENKUMO_TOKEN`.
    #[arg(long)]
    print_token: bool,
}

#[derive(Subcommand)]
enum UserCommand {
    /// Every User and their Role.
    List,
    /// Add a User, an Admin, with their first Password.
    Add { name: String },
    /// Remove a User, signing them out everywhere and revoking their App
    /// Passwords. The Owner can't be removed; hand ownership over first.
    Remove { name: String },
    /// Set a User's Password without the old one and sign them out
    /// everywhere. On the box itself, without --instance, it works for
    /// any User, the Owner included.
    ResetPassword { name: String },
    /// Make another User the Owner; you become an Admin.
    HandOver { name: String },
}

#[derive(Subcommand)]
enum PasswordCommand {
    /// Change your Password, signing out your other Sign-ins.
    Change,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Turn {
    On,
    Off,
}

#[derive(Subcommand)]
enum SignInCommand {
    /// A User's Sign-ins: the machine, and its id.
    List {
        /// Whose; yours if not given.
        #[arg(long)]
        user: Option<String>,
    },
    /// Sign out one Sign-in, by its machine or id, or every one.
    SignOut {
        #[arg(required_unless_present = "everywhere")]
        sign_in: Option<String>,
        /// Sign out every one of the User's Sign-ins, this one too.
        #[arg(long, conflicts_with = "sign_in")]
        everywhere: bool,
        /// Whose; yours if not given.
        #[arg(long)]
        user: Option<String>,
    },
}

#[derive(Subcommand)]
enum AppPasswordCommand {
    /// Make an App Password and print it. It is shown only this once.
    Add { name: String },
    /// A User's App Passwords: the name, and its id.
    List {
        /// Whose; yours if not given.
        #[arg(long)]
        user: Option<String>,
    },
    /// Revoke an App Password, by its name or id.
    Revoke {
        app_password: String,
        /// Whose; yours if not given.
        #[arg(long)]
        user: Option<String>,
    },
}

#[derive(Subcommand)]
enum PassphraseCommand {
    /// Lock the drive under a new Passphrase. Nothing stored is re-uploaded;
    /// the old Passphrase stops working, including on Catalog Snapshots.
    Change,
    /// Have the Instance keep the Passphrase and unlock itself at every
    /// start, or stop it. Anyone who takes the computer it runs on then
    /// gets every file.
    UnlockAutomatically {
        #[arg(value_enum)]
        turn: Turn,
    },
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
        #[arg(long, value_parser = zenkumo_core::parse_size)]
        cap: Option<u64>,
        /// Space to leave free for your own use of the account. Without it,
        /// a folder keeps a tenth of its disk, at least 2 GiB, free.
        #[arg(long, value_parser = zenkumo_core::parse_size, default_value = "0")]
        reserve: u64,
        /// Take the account over from the Zenkumo Instance that owns it.
        /// That Instance can no longer write to it.
        #[arg(long)]
        take_over: bool,
        /// Also delete what the other drive left on it, its files and
        /// Catalog Snapshots, once taken over. That drive can then never
        /// be restored from this account.
        #[arg(long, requires = "take_over")]
        purge: bool,
        /// Take it over without asking, though it holds another drive's
        /// files. A Purge of another drive's files is still confirmed by
        /// typing the account's name.
        #[arg(long, requires = "take_over")]
        yes: bool,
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
        #[arg(long, value_parser = zenkumo_core::parse_size, conflicts_with = "no_cap")]
        cap: Option<u64>,
        /// Remove the Capacity Cap.
        #[arg(long)]
        no_cap: bool,
        #[arg(long, value_parser = zenkumo_core::parse_size)]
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
    /// Set how many channels a Discord Storage Account spreads its
    /// Chunks over, 1 to 500, a server's most. More are made at once;
    /// with fewer, the Chunks on the newest channels are moved onto the
    /// rest, then those channels are deleted. The home channel stays.
    Channels {
        name: String,
        #[arg(value_parser = clap::value_parser!(u32).range(1..=i64::from(zenkumo_core::DISCORD_MAX_CHANNELS)))]
        channels: u32,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ProviderKind {
    /// A folder on this machine.
    LocalDir,
    /// A bot posting into channels of a Discord server you own: with
    /// `--server`, a category of channels it makes itself; with `--channel`,
    /// one channel you made. The bot
    /// token is read from the `ZENKUMO_DISCORD_TOKEN` environment variable, or asked for.
    Discord,
}

#[derive(Args)]
struct LoginArgs {
    /// Folder for the local-dir Provider. When adding one, leave it out for
    /// a folder the Instance picks in its home, always its to write.
    #[arg(long)]
    path: Option<PathBuf>,
    /// The Discord channel's ID. The bot needs permission there to view
    /// the channel, send messages, attach files, read message history and
    /// pin messages.
    #[arg(long, conflicts_with_all = ["path", "server"])]
    channel: Option<String>,
    /// The Discord server's ID. The bot makes a private category, named
    /// after the Storage Account, of `--channels` channels, or takes over
    /// one of that name. It needs Manage Channels there, and permission to
    /// view channels, send messages, attach files, read message history and
    /// pin messages.
    #[arg(long, conflicts_with = "path")]
    server: Option<String>,
    /// How many channels to make in the server's category: each one more
    /// spreads uploads wider, for more speed.
    #[arg(long, requires = "server", default_value_t = zenkumo_core::DISCORD_CHANNELS)]
    channels: u32,
}

impl LoginArgs {
    fn login(&self, provider: ProviderKind) -> Result<Login> {
        match provider {
            ProviderKind::LocalDir => Ok(Login::LocalDir {
                path: self.path.clone().context("local-dir needs --path")?,
            }),
            ProviderKind::Discord => {
                if self.server.is_none() && self.channel.is_none() {
                    bail!("discord needs --server or --channel");
                }
                let token = BotToken(secret("Discord bot token", DISCORD_TOKEN_ENV)?);
                Ok(match (&self.server, &self.channel) {
                    (Some(server), _) => {
                        Login::discord_server(token, server.clone(), self.channels)
                    }
                    (None, channel) => Login::discord(token, channel.clone().unwrap_or_default()),
                })
            }
        }
    }

    /// The login for a new account: `None` for a folder the Instance picks.
    fn added(&self, provider: ProviderKind) -> Result<Option<Login>> {
        match (provider, &self.path) {
            (ProviderKind::LocalDir, None) => Ok(None),
            _ => self.login(provider).map(Some),
        }
    }

    /// Which Provider the given options are a login for, if any.
    fn provider(&self) -> Option<ProviderKind> {
        if self.path.is_some() {
            Some(ProviderKind::LocalDir)
        } else if self.channel.is_some() || self.server.is_some() {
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
    if let Command::Install(args) = &cli.command {
        return run_install(args, cli.home);
    }
    if let Command::Uninstall(args) = &cli.command {
        let Some(layout) = service_layout(args.user, "Removing")? else {
            return Ok(());
        };
        return install::uninstall(&install::machine::RealMachine, &layout, args.purge);
    }
    if let Some(url) = cli.instance {
        return on_instance(&url, cli.allow_plain_http, &cli.command);
    }
    // Plain `zenkumo status` on a box with the service installed.
    if matches!(cli.command, Command::Status)
        && cli.home.is_none()
        && std::env::var_os("ZENKUMO_HOME").is_none()
        && let Some((layout, unit)) = install::installed(&install::machine::RealMachine)
    {
        install::report(
            &install::machine::RealMachine,
            layout.scope,
            &unit,
            install::Version::ours(),
        );
        return Ok(());
    }
    let home = home(cli.home)?;
    if let Command::Serve {
        listen,
        scrub_every,
        check_every,
    } = cli.command
    {
        let options = zenkumo_instance::Options {
            scrub_every,
            check_every,
            ..zenkumo_instance::Options::default()
        };
        return serve(&home, listen, cli.allow_plain_http, &options);
    }
    if on_an_instance_only(&cli.command) {
        bail!("this command works on an Instance: pass --instance or set ZENKUMO_INSTANCE");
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
        .transpose()
        .map_err(|e| match (&e, &cli.command) {
            (zenkumo_core::Error::Served(url), Command::User(UserCommand::ResetPassword { .. })) => {
                anyhow::anyhow!(
                    "the Instance at {url} serves this drive; stop it, reset the Password, then start it again"
                )
            }
            _ => e.into(),
        })?;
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
    // The box is the root of trust: no Passphrase or Password needed.
    if let Command::User(UserCommand::ResetPassword { name }) = &cli.command {
        let password = new_password(NEW_PASSWORD_ENV)?;
        LockedDrive::open(&home)?.reset_password(name, &password)?;
        println!("Reset {name}'s Password, and signed them out everywhere.");
        return Ok(());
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
        | Command::Account(AccountCommand::Ls) => false,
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
        | Command::User(_) => true,
        Command::Serve { .. }
        | Command::Unlock
        | Command::Setup(_)
        | Command::Login(_)
        | Command::Logout
        | Command::Password(_)
        | Command::SignIn(_)
        | Command::AppPassword(_)
        | Command::Install(_)
        | Command::Uninstall(_) => unreachable!("handled before"),
    }
}

/// Where the service is, for `--user` or not: `None` once it has run this
/// command again through sudo, since a system service needs root.
fn service_layout(user: bool, doing: &str) -> Result<Option<install::Layout>> {
    let root = install::machine::is_root();
    if user {
        if root {
            bail!("--user is for a service of your own; run it as yourself, without sudo");
        }
        return Ok(Some(install::Layout::user()?));
    }
    if root {
        return Ok(Some(install::Layout::system()));
    }
    println!("{doing} the system service needs root; asking sudo.");
    let status = std::process::Command::new("sudo")
        .arg("--preserve-env=ZENKUMO_HOME")
        .arg(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .status()
        .context("running sudo; or use a service of your own with --user")?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(None)
}

/// `zenkumo install`.
fn run_install(args: &InstallArgs, home: Option<PathBuf>) -> Result<()> {
    let Some(layout) = service_layout(args.user, "Installing")? else {
        return Ok(());
    };
    let asked = install::Asked {
        listen: args.listen,
        home,
        yes: args.yes,
    };
    install::install(
        &install::machine::RealMachine,
        &layout,
        &asked,
        install::Version::ours(),
    )
}

/// Whether `command` works only on an Instance, from a signed-in machine.
fn on_an_instance_only(command: &Command) -> bool {
    match command {
        Command::Unlock
        | Command::Setup(_)
        | Command::Login(_)
        | Command::Logout
        | Command::Password(_)
        | Command::SignIn(_)
        | Command::AppPassword(_) => true,
        Command::User(user) => !matches!(user, UserCommand::ResetPassword { .. }),
        _ => false,
    }
}

/// Runs `command` on the Instance at `url`, from this machine.
fn on_instance(url: &str, allow_plain_http: bool, command: &Command) -> Result<()> {
    // A wrong URL fails before anything is asked for.
    Client::check_url(url, allow_plain_http)?;
    match command {
        Command::Setup(args) => return sign_in(url, allow_plain_http, &args.sign_in, Some(args)),
        Command::Login(args) => return sign_in(url, allow_plain_http, args, None),
        _ => {}
    }
    let Some(token) = std::env::var(TOKEN_ENV).ok().map_or_else(
        || keychain::kept(url).map_err(anyhow::Error::msg),
        |t| Ok(Some(t)),
    )?
    else {
        bail!(
            "this machine isn't signed in to {url}: sign in with `zenkumo login`, or set {TOKEN_ENV}"
        );
    };
    let instance = Client::new(url, SignInSecret::new(token), allow_plain_http)?;
    if let Some(request) = admin_request(command)? {
        let done = administer(&request, confirmed_take_over(command), |request| {
            instance.admin(request).map_err(|e| match e {
                ClientError::RefusedFor { why, kind } => (why, Some(kind)),
                e => (e.to_string(), None),
            })
        })?;
        return print_done(done);
    }
    match command {
        Command::Unlock => {
            instance.unlock(&passphrase("Passphrase: ")?)?;
            println!("Unlocked the Instance at {url}.");
        }
        Command::Logout => {
            let this = instance.sign_ins()?.this_sign_in;
            instance.sign_out(&this)?;
            keychain::forget(url);
            println!("Signed this machine out of {url}.");
        }
        Command::User(user) => on_users(&instance, user)?,
        Command::Password(PasswordCommand::Change) => {
            let current = secret("Current Password", PASSWORD_ENV)?;
            instance.change_password(&current, &new_password(NEW_PASSWORD_ENV)?)?;
            println!("Changed your Password, and signed out your other Sign-ins.");
        }
        Command::SignIn(sign_in) => on_sign_ins(&instance, url, sign_in)?,
        Command::AppPassword(app_password) => on_app_passwords(&instance, app_password)?,
        Command::Status => print_status(&instance.status()?),
        Command::Put { .. }
        | Command::Get { .. }
        | Command::Ls { .. }
        | Command::Mv { .. }
        | Command::Rm { .. } => bail!(
            "reach the files on an Instance over WebDAV at {url}/dav, signing in with your name and an App Password from `zenkumo app-password add`; or unset ZENKUMO_INSTANCE to use the drive on this machine"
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
    options: &zenkumo_instance::Options,
) -> Result<()> {
    if !listen.ip().is_loopback() && !allow_plain_http {
        bail!(
            "{listen} is reachable beyond this machine, and the Instance serves plain HTTP; put TLS in front of it (a reverse proxy, or a private network such as Tailscale) and pass --allow-plain-http, or listen on 127.0.0.1"
        );
    }
    let listener =
        TcpListener::bind(listen).with_context(|| format!("cannot listen on {listen}"))?;
    let addr = listener.local_addr()?;
    // Only once the home is claimed, so whoever waits for this line finds
    // it served (#93).
    zenkumo_instance::serve(home, listener, options, || {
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

fn warn_of_snapshot_problem(drive: &Drive) {
    if let Some(problem) = drive.snapshot_problem() {
        eprintln!("zenkumo: warning: {problem}");
    }
}

fn command(drive: &mut Drive, command: Command) -> Result<()> {
    if let Some(request) = admin_request(&command)? {
        let done = administer(&request, confirmed_take_over(&command), |request| {
            admin::run(drive, request.clone()).map_err(|f| (f.to_string(), f.kind()))
        })?;
        return print_done(done);
    }
    match command {
        Command::Init { .. }
        | Command::Restore { .. }
        | Command::Serve { .. }
        | Command::Unlock
        | Command::Setup(_)
        | Command::Login(_)
        | Command::Logout
        | Command::User(_)
        | Command::Password(_)
        | Command::SignIn(_)
        | Command::AppPassword(_)
        | Command::Install(_)
        | Command::Uninstall(_) => {
            unreachable!("handled before opening")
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
            upkeep: None,
            unlocks_itself: drive.unlocks_itself(),
            garbage_left: drive.garbage_left()?,
        }),
    }
    Ok(())
}

/// Signs in to the Instance at `url` with a name and Password, making
/// its Owner first with the Setup Code and the Passphrase if `setup`,
/// then keeps the Sign-in in the keychain, or prints it.
fn sign_in(
    url: &str,
    allow_plain_http: bool,
    args: &SignInArgs,
    setup: Option<&SetupArgs>,
) -> Result<()> {
    let code = setup
        .map(|_| secret("Setup Code", SETUP_CODE_ENV))
        .transpose()?;
    let user = match &args.user {
        Some(user) => user.clone(),
        None => ask_plainly("Name: ", "your name", "--user")?,
    };
    let password = if setup.is_some() {
        new_password(NEW_PASSWORD_ENV)?
    } else {
        secret("Password", PASSWORD_ENV)?
    };
    // The drive's: a new one, unless it was made with `zenkumo init`.
    let passphrase = setup.map(|_| new_passphrase(PASSPHRASE_ENV)).transpose()?;
    let machine = args.machine.clone().unwrap_or_else(this_machines_name);
    let details = SignInDetails {
        user: &user,
        password: &password,
        machine: &machine,
    };
    let secret = match (&code, &passphrase, setup) {
        (Some(code), Some(passphrase), Some(setup)) => {
            let setup = SetupDetails {
                code,
                passphrase,
                unlock_itself: setup.unlock_automatically,
            };
            Client::make_owner(url, allow_plain_http, &setup, &details)?
        }
        _ => Client::sign_in(url, allow_plain_http, &details)?,
    };
    if args.print_token {
        println!("{}", secret.expose());
        return Ok(());
    }
    let kept = match keychain::keep(url, secret.expose()) {
        Ok(kept) => kept,
        Err(why) => {
            // A Sign-in this machine can't keep is ended at once.
            let _ = Client::new(url, secret, allow_plain_http).and_then(|c| {
                let this = c.sign_ins()?.this_sign_in;
                c.sign_out(&this)
            });
            bail!(
                "this machine could not keep the Sign-in: {why}; sign in with --print-token and give the secret in {TOKEN_ENV}"
            );
        }
    };
    if let keychain::Kept::InFile(path) = kept {
        println!(
            "No keychain on this machine: the Sign-in is kept in {}, readable only by you.",
            path.display()
        );
    }
    let made = if setup.is_some() {
        "Made the Owner, and signed"
    } else {
        "Signed"
    };
    println!("{made} in to {url} as {user}.");
    Ok(())
}

fn on_users(instance: &Client, command: &UserCommand) -> Result<()> {
    match command {
        UserCommand::List => {
            let mut out = io::stdout().lock();
            for user in instance.users()? {
                let role = match user.role {
                    zenkumo_core::Role::Owner => "owner",
                    zenkumo_core::Role::Admin => "admin",
                };
                writeln!(out, "{}\t{role}", user.name)?;
            }
        }
        UserCommand::Add { name } => {
            instance.add_user(name, &new_password(NEW_PASSWORD_ENV)?)?;
            println!(
                "Added {name}, an Admin. They sign in with `zenkumo login`, or from the desktop app."
            );
        }
        UserCommand::Remove { name } => {
            instance.remove_user(name)?;
            println!("Removed {name}, and signed them out everywhere.");
        }
        UserCommand::ResetPassword { name } => {
            instance.reset_password_of(name, &new_password(NEW_PASSWORD_ENV)?)?;
            println!("Reset {name}'s Password, and signed them out everywhere.");
        }
        UserCommand::HandOver { name } => {
            instance.hand_over(name)?;
            println!("{name} is now the Owner, and you are an Admin.");
        }
    }
    Ok(())
}

fn on_sign_ins(instance: &Client, url: &str, command: &SignInCommand) -> Result<()> {
    let mine = instance.sign_ins()?;
    let theirs = |user: &Option<String>| -> Result<Option<String>> {
        Ok(user.clone().filter(|u| !same_name(u, &mine.user)))
    };
    match command {
        SignInCommand::List { user } => {
            let sign_ins = match theirs(user)? {
                Some(user) => instance.sign_ins_of(&user)?,
                None => mine.sign_ins.clone(),
            };
            let mut out = io::stdout().lock();
            for s in sign_ins {
                let this = if s.id == mine.this_sign_in {
                    "\tthis machine"
                } else {
                    ""
                };
                writeln!(out, "{}\t{}{this}", s.machine, s.id)?;
            }
        }
        SignInCommand::SignOut {
            sign_in,
            everywhere: true,
            user,
        } => {
            debug_assert!(sign_in.is_none());
            if let Some(user) = theirs(user)? {
                instance.sign_out_everywhere_of(&user)?;
                println!("Signed {user} out everywhere.");
            } else {
                instance.sign_out_everywhere()?;
                keychain::forget(url);
                println!("Signed you out everywhere, this machine too.");
            }
        }
        SignInCommand::SignOut { sign_in, user, .. } => {
            let which = sign_in.as_deref().unwrap_or_default();
            let user = theirs(user)?;
            let sign_ins = match &user {
                Some(user) => instance.sign_ins_of(user)?,
                None => mine.sign_ins.clone(),
            };
            let found = pick(
                sign_ins.iter().map(|s| (s.id.as_str(), s.machine.as_str())),
                which,
                "Sign-in",
            )?;
            match &user {
                Some(user) => instance.sign_out_of(user, &found)?,
                None => instance.sign_out(&found)?,
            }
            if user.is_none() && found == mine.this_sign_in {
                keychain::forget(url);
            }
            println!("Signed out {which}.");
        }
    }
    Ok(())
}

fn on_app_passwords(instance: &Client, command: &AppPasswordCommand) -> Result<()> {
    match command {
        AppPasswordCommand::Add { name } => {
            let made = instance.make_app_password(name)?;
            let me = instance.sign_ins()?.user;
            eprintln!(
                "Made the App Password {name}. It is shown only now: give it, with your name, {me}, to the file manager."
            );
            println!("{}", made.secret.expose());
        }
        AppPasswordCommand::List { user } => {
            let listed = match user {
                Some(user) => instance.app_passwords_of(user)?,
                None => instance.app_passwords()?,
            };
            let mut out = io::stdout().lock();
            for a in listed {
                writeln!(out, "{}\t{}", a.name, a.id)?;
            }
        }
        AppPasswordCommand::Revoke { app_password, user } => {
            let listed = match user {
                Some(user) => instance.app_passwords_of(user)?,
                None => instance.app_passwords()?,
            };
            let found = pick(
                listed.iter().map(|a| (a.id.as_str(), a.name.as_str())),
                app_password,
                "App Password",
            )?;
            match user {
                Some(user) => instance.revoke_app_password_of(user, &found)?,
                None => instance.revoke_app_password(&found)?,
            }
            println!("Revoked {app_password}.");
        }
    }
    Ok(())
}

/// The id of the one `(id, name)` that `which` is the id or the name of.
fn pick<'a>(
    items: impl Iterator<Item = (&'a str, &'a str)>,
    which: &str,
    what: &str,
) -> Result<String> {
    let items: Vec<_> = items.collect();
    if let Some((id, _)) = items.iter().find(|(id, _)| *id == which) {
        return Ok((*id).to_owned());
    }
    let named: Vec<_> = items
        .iter()
        .filter(|(_, name)| same_name(name, which))
        .collect();
    match named.as_slice() {
        [(id, _)] => Ok((*id).to_owned()),
        [] => bail!("there is no {what} {which}"),
        _ => bail!(
            "{} {what}s are called {which}; give the id of one",
            named.len()
        ),
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// This machine's host name, as the list of Sign-ins shows it.
fn this_machines_name() -> String {
    let name = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| {
            let out = std::process::Command::new("hostname").output().ok()?;
            String::from_utf8(out.stdout).ok()
        })
        .unwrap_or_default();
    let name = name.trim();
    let name = name.strip_suffix(".local").unwrap_or(name);
    if name.is_empty() {
        "zenkumo CLI".to_owned()
    } else {
        name.chars().take(64).collect()
    }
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
        Command::Passphrase(PassphraseCommand::UnlockAutomatically { turn }) => {
            Admin::UnlockItself {
                passphrase: match turn {
                    Turn::On => Some(passphrase("Passphrase: ")?),
                    Turn::Off => None,
                },
            }
        }
        Command::Account(AccountCommand::Add {
            name,
            provider,
            login,
            cap,
            reserve,
            take_over,
            purge,
            yes: _,
        }) => Admin::AddAccount {
            name: name.clone(),
            login: login.added(*provider)?,
            cap: *cap,
            reserve: *reserve,
            take_over: *take_over,
            purge: *purge,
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
        Command::Account(AccountCommand::Channels { name, channels }) => Admin::SetChannels {
            name: name.clone(),
            channels: *channels,
        },
        Command::Scrub => Admin::Scrub,
        Command::Repair => Admin::Repair,
        _ => return Ok(None),
    }))
}

/// Whether `command` takes a Storage Account over without asking.
fn confirmed_take_over(command: &Command) -> bool {
    matches!(
        command,
        Command::Account(AccountCommand::Add { yes: true, .. })
    )
}

/// Runs `request` with `run`, saying what to do when it is refused. A
/// take-over is first asked for without one, so taking over an account
/// that holds another drive's files is confirmed first, unless `yes`
/// (#258).
fn administer(
    request: &Admin,
    yes: bool,
    mut run: impl FnMut(&Admin) -> Result<Done, (String, Option<RefusalKind>)>,
) -> Result<Done> {
    let refused = |(why, kind): (String, Option<RefusalKind>)| {
        anyhow!(
            "{why}{}",
            match kind {
                Some(RefusalKind::OwnedByAnotherInstance { .. }) => {
                    "; pass --take-over if it should use this one instead"
                }
                Some(RefusalKind::NeedsForce) => ", or pass --force to remove it anyway",
                None => "",
            }
        )
    };
    // Fewer channels: the Chunks on the rest are moved now, as the user
    // waits, rather than as upkeep later.
    if let Admin::SetChannels { .. } = request {
        run(request).map_err(refused)?;
        return run(&Admin::Move).map_err(refused);
    }
    let Admin::AddAccount {
        take_over: true,
        purge,
        name,
        ..
    } = request
    else {
        return run(request).map_err(refused);
    };
    let mut asked = request.clone();
    if let Admin::AddAccount { take_over, .. } = &mut asked {
        *take_over = false;
    }
    match run(&asked) {
        Err((
            _,
            Some(RefusalKind::OwnedByAnotherInstance {
                holds_another_drive,
            }),
        )) => {
            if *purge && holds_another_drive {
                confirm_purge(name)?;
            } else if *purge && !yes {
                eprintln!(
                    "Everything another Zenkumo Instance stored on this account will be deleted."
                );
                let answer = ask_plainly(
                    "Take it over and purge it? [y/N] ",
                    "a confirmation",
                    "--yes",
                )?;
                if !matches!(answer.as_str(), "y" | "Y" | "yes") {
                    bail!("nothing was changed");
                }
            } else if holds_another_drive && !yes {
                eprintln!(
                    "This account holds another drive's files. Taking it over won't bring them here, and the account can then no longer restore that drive."
                );
                let answer = ask_plainly("Take it over anyway? [y/N] ", "a confirmation", "--yes")?;
                if !matches!(answer.as_str(), "y" | "Y" | "yes") {
                    bail!("nothing was changed");
                }
            }
            run(request).map_err(refused)
        }
        answer => answer.map_err(refused),
    }
}

fn print_done(done: Done) -> Result<()> {
    match done {
        Done::Changed => {}
        Done::Snapshot => println!("Stored a Catalog Snapshot on every Storage Account."),
        Done::PassphraseChanged => println!("Changed the Passphrase."),
        Done::UnlocksItself {
            unlocks_itself: true,
        } => println!(
            "The Instance keeps the Passphrase and unlocks itself at every start. Anyone who takes the computer it runs on gets every file."
        ),
        Done::UnlocksItself {
            unlocks_itself: false,
        } => println!("The Instance forgot the Passphrase; it starts locked from now on."),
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
                let provider = match a.channels {
                    Some(1) => format!("{} (1 channel)", a.provider),
                    Some(n) => format!("{} ({n} channels)", a.provider),
                    None => a.provider.clone(),
                };
                writeln!(
                    out,
                    "{}\t{provider}\t{state}\t{}\t{room}\t{}\t{}",
                    a.name,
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
        Done::Purged { report } => match report {
            Some(report) => println!(
                "Purge of {} deleted {} blob(s) another drive left.",
                report.account, report.deleted
            ),
            None => println!("No Purge is waiting."),
        },
        Done::Moved { report } => match report {
            Some(report) if report.channels > 0 => println!(
                "Moved {} Chunk(s) of {} and deleted {} channel(s).",
                report.moved, report.account, report.channels
            ),
            Some(_) | None => println!("Channels set."),
        },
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
    if status.unlocks_itself {
        println!("Unlocks itself at every start: yes");
    }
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
    if let Some(Upkeep { job, progress }) = &status.upkeep {
        let (what, done) = match job {
            UpkeepJob::Scrub => ("Scrub".to_owned(), "Chunks checked"),
            UpkeepJob::Repair => ("Repair".to_owned(), "Chunks repaired"),
            UpkeepJob::Drain { account } => (format!("Drain of {account}"), "Replicas moved"),
            UpkeepJob::Move { account, channels } => (
                format!("Moving Chunks off {channels} channel(s) of {account}"),
                "Chunks moved",
            ),
            UpkeepJob::Purge { account } => {
                println!(
                    "Running: Purge of {account}, {} blobs deleted",
                    progress.done
                );
                return;
            }
        };
        println!(
            "Running: {what}, {} of {} {done}",
            progress.done, progress.of
        );
    }
    if status.garbage_left > 0 {
        println!("Freeing space: {} blob(s) left", status.garbage_left);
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
/// Gives this machine's Sign-in secret without a prompt, for scripts.
const TOKEN_ENV: &str = "ZENKUMO_TOKEN";
/// Gives the User's Password for `login` and `password change` without a
/// prompt.
const PASSWORD_ENV: &str = "ZENKUMO_PASSWORD";
/// Gives a new Instance's Setup Code for `setup` without a prompt.
const SETUP_CODE_ENV: &str = "ZENKUMO_SETUP_CODE";
/// Gives the new Password for `user add`, `user reset-password`, `setup`
/// and `password change` without a prompt.
const NEW_PASSWORD_ENV: &str = "ZENKUMO_NEW_PASSWORD";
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

/// Asks for something that isn't a secret, shown as it is typed.
/// Has the user type `name` to Purge an account holding another drive's
/// files: no flag skips it, so it is never done by a script (#265).
fn confirm_purge(name: &str) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        bail!(
            "purging an account that holds another drive's files is confirmed by typing its name, and there is no terminal to ask on; nothing was changed"
        );
    }
    eprintln!(
        "This account holds another drive's files. A Purge deletes them and its Catalog Snapshots: that drive can never be restored from this account."
    );
    eprint!("Type the account's name, {name}, to purge it: ");
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if answer.trim() != name {
        bail!("nothing was changed");
    }
    Ok(())
}

fn ask_plainly(prompt: &str, what: &str, flag: &str) -> Result<String> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        bail!("{what} is needed and there is no terminal to ask for it on; pass {flag}");
    }
    eprint!("{prompt}");
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().to_owned())
}

/// Asks for a Passphrase twice, unless the environment variable `env`
/// gives it.
fn new_passphrase(env: &str) -> Result<String> {
    let strong = |p: String| match zenkumo_core::weakness(&p) {
        Some(weakness) => Err(zenkumo_core::Error::WeakPassphrase(weakness).into()),
        None => Ok(p),
    };
    if let Ok(p) = std::env::var(env) {
        return strong(p);
    }
    eprintln!(
        "Choose a Passphrase of at least {} characters. If you forget it, the drive cannot be recovered.",
        zenkumo_core::MIN_SECRET_CHARS
    );
    let first = strong(ask("New Passphrase: ", "a new Passphrase", env)?)?;
    if ask("Repeat Passphrase: ", "a new Passphrase", env)? != first {
        bail!("the Passphrases do not match");
    }
    Ok(first)
}

/// Asks for a new Password twice, unless the environment variable `env`
/// gives it.
fn new_password(env: &str) -> Result<String> {
    if let Ok(p) = std::env::var(env) {
        return Ok(p);
    }
    let first = ask("New Password: ", "a new Password", env)?;
    if let Some(weakness) = zenkumo_core::weakness(&first) {
        return Err(zenkumo_core::Error::WeakPassword(weakness).into());
    }
    if ask("Repeat Password: ", "a new Password", env)? != first {
        bail!("the Passwords do not match");
    }
    Ok(first)
}

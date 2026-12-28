//! Command-line syntax.
//!
//! Nouns group the commands and verbs are subcommands (clig.dev). Every
//! description is one line; every command's help leads with examples. The
//! directory options belong to `rivulet` itself and appear only in
//! `rivulet --help`. `tests/help.rs` checks these rules.
use clap::{
    ArgMatches, Args, Parser, Subcommand, ValueEnum,
    builder::{PossibleValue, PossibleValuesParser, TypedValueParser},
};
use rivulet_control::{
    EventKind,
    types::{DnsOrigin, FlowSessionKey, Network},
};
use std::{ffi::OsString, path::PathBuf};

/// Bytes at which `--log-file` is rotated, by default.
pub const LOG_MAX_SIZE: u64 = 10 << 20;
/// Rotated copies of `--log-file` kept by default: `.1` (the newest) to `.3`.
pub const LOG_KEEP: u32 = 3;

/// Help examples: `Examples:` and one command a line, shown before the options.
macro_rules! examples {
    ($($line:literal),+ $(,)?) => {
        concat!("Examples:", $("\n  ", $line),+)
    };
}

/// The layout of every help page: the description, the usage, the
/// examples, then the subcommands and options.
const TEMPLATE: &str =
    "{about-with-newline}\n{usage-heading} {usage}\n\n{before-help}{all-args}{after-help}";

/// The commands of `rivulet --help` by what they are for. Every command is
/// in one group (`tests/help.rs`).
pub const GROUPS: [(&str, &[&str]); 5] = [
    (
        "See what is going on",
        &["status", "nodes", "networks", "insight", "logs", "events"],
    ),
    (
        "Find out about a connection",
        &["why", "rules", "diagnose", "flows", "dns"],
    ),
    (
        "Choose where traffic goes",
        &["groups", "mode", "capture", "standby", "tailscale"],
    ),
    (
        "Configure",
        &[
            "config",
            "overlays",
            "changes",
            "profiles",
            "device",
            "subscriptions",
            "rule-sets",
            "managed",
            "devices",
            "follow",
            "share",
        ],
    ),
    (
        "Run the kernel",
        &[
            "service",
            "run",
            "supervise",
            "update",
            "upgrade",
            "cleanup",
            "paths",
            "version",
            "licenses",
            "passwd",
        ],
    ),
];

/// The command with the help layout applied to every subcommand.
pub fn command() -> clap::Command {
    /// `inherited` are the options every command takes but only the first
    /// page lists.
    fn shape(command: clap::Command, inherited: &[clap::Arg]) -> clap::Command {
        command
            .help_template(TEMPLATE)
            .args(inherited)
            .mut_subcommands(|c| shape(c, inherited))
    }
    let command = <Cli as clap::CommandFactory>::command();
    let inherited: Vec<_> = command
        .get_arguments()
        .filter(|a| a.is_global_set() && (a.get_env().is_some() || a.get_id() == "on_device"))
        .map(|a| a.clone().hide(true))
        .collect();
    let command = command.mut_subcommands(|c| shape(c, &inherited));
    // clap lists subcommands under one heading only.
    let mut commands = String::new();
    for (heading, names) in GROUPS {
        commands.push_str(heading);
        commands.push_str(":\n");
        for name in names {
            let about = command
                .find_subcommand(name)
                .and_then(clap::Command::get_about);
            let about = about.map(ToString::to_string).unwrap_or_default();
            commands.push_str(&format!("  {name:<13} {about}\n"));
        }
        commands.push('\n');
    }
    let docs = documentation().map_or_else(String::new, |dir| {
        format!(
            "Guides and the reference of every configuration field, in Chinese: {}\n\n",
            dir.join("index.md").display()
        )
    });
    command.help_template(format!(
        "{{about-with-newline}}\n{{usage-heading}} {{usage}}\n\n{{before-help}}{commands}\
         `rivulet <command> --help` has the examples and options of a command.\n\n{docs}\
         Options:\n{{options}}"
    ))
}

/// The documentation that came with this executable: in the app bundle's
/// resources, or beside it.
fn documentation() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // Someone may run it through a link in their PATH.
    let exe = if cfg!(unix) {
        exe.canonicalize().ok()?
    } else {
        exe
    };
    let dir = exe.parent()?;
    [dir.parent()?.join("Resources/docs"), dir.join("docs")]
        .into_iter()
        .find(|docs| docs.join("index.md").is_file())
}

/// Parses the process arguments with [`command`].
pub fn parse() -> Result<Cli, clap::Error> {
    use clap::FromArgMatches;
    let matches = matches(std::env::args_os().collect())?;
    let mut cli = Cli::from_arg_matches(&matches)?;
    cli.words = "rivulet".into();
    let mut matches = &matches;
    while let Some((name, inner)) = matches.subcommand() {
        cli.words.push(' ');
        cli.words.push_str(name);
        matches = inner;
    }
    Ok(cli)
}

/// Reads the words of a command line. A group of commands without the
/// command stands for its `list`, or its `status` when it lists nothing:
/// only commands that look are ever chosen this way.
fn matches(mut words: Vec<OsString>) -> Result<ArgMatches, clap::Error> {
    use clap::error::ErrorKind;
    let error = match command().try_get_matches_from(&words) {
        Ok(matches) => return Ok(matches),
        Err(error) => error,
    };
    if !matches!(
        error.kind(),
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand | ErrorKind::MissingSubcommand
    ) {
        return Err(error);
    }
    let root = command().ignore_errors(true);
    let Ok(typed) = root.clone().try_get_matches_from(&words) else {
        return Err(error);
    };
    let (mut group, mut typed) = (&root, &typed);
    while let Some((name, inner)) = typed.subcommand() {
        let Some(sub) = group.find_subcommand(name) else {
            return Err(error);
        };
        (group, typed) = (sub, inner);
    }
    let look = ["list", "status"]
        .into_iter()
        .find(|name| group.find_subcommand(name).is_some())
        // `rivulet` alone introduces itself.
        .filter(|_| group.get_name() != root.get_name());
    let Some(look) = look else {
        return Err(error);
    };
    words.push(look.into());
    command().try_get_matches_from(words)
}

/// Rivulet proxy kernel: `rivulet run` starts it, the other commands control it.
#[derive(Debug, Parser)]
// `--version` prints the build (`rivulet 0.0.0+3f2a9c1b7e44`), the one `daemon.info`
// reports: the macOS app compares it with the running kernel's.
// (`RIVULET_BUILD` is set by build.rs; the documentation check compiles this file
// without it.)
#[command(
    name = "rivulet",
    version = option_env!("RIVULET_BUILD").unwrap_or(env!("CARGO_PKG_VERSION")),
    before_help = examples!(
        "rivulet status                             # what runs and what needs you",
        "rivulet why youtube.com                    # where a destination goes, and why",
        "rivulet insight problems --since 24h       # what was slow or failed, and when",
        "rivulet config plan new.jsonc              # what a file would change; then config apply",
        "rivulet overlays add --for 10m patch.jsonc # not sure: a change that undoes itself",
    )
)]
pub struct Cli {
    /// Directory paths shared by every subcommand.
    #[command(flatten)]
    pub dirs: DirArgs,
    /// Control socket to connect to, instead of searching the runtime directories.
    #[arg(long, global = true, env = "RIVULET_SOCKET", value_name = "PATH")]
    pub socket: Option<PathBuf>,
    /// Look at a paired device, by name, or change it; `rivulet devices --help` shows the steps.
    // `device` is what many commands call an argument of their own.
    #[arg(
        long = "device",
        global = true,
        value_name = "DEVICE",
        allow_hyphen_values = true,
        conflicts_with = "show_secrets"
    )]
    pub on_device: Option<String>,
    /// Print the result as JSON; a failure goes to standard error as {"error": ...}.
    #[arg(long, global = true, display_order = 900)]
    pub json: bool,
    /// Show passwords, keys and whole addresses instead of (redacted).
    #[arg(long, global = true, display_order = 901)]
    pub show_secrets: bool,
    /// The command's words, such as `rivulet groups select`.
    #[arg(skip)]
    pub words: String,
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// Directory overrides, given anywhere on the command line.
#[derive(Debug, Args)]
pub struct DirArgs {
    /// Configuration directory.
    #[arg(long, global = true, env = "RIVULET_CONFIG_DIR", value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// State directory: runtime state and configuration history.
    #[arg(long, global = true, env = "RIVULET_STATE_DIR", value_name = "DIR")]
    pub state_dir: Option<PathBuf>,
    /// Cache directory: re-downloadable data.
    #[arg(long, global = true, env = "RIVULET_CACHE_DIR", value_name = "DIR")]
    pub cache_dir: Option<PathBuf>,
    /// Runtime directory: holds the control socket.
    #[arg(long, global = true, env = "RIVULET_RUNTIME_DIR", value_name = "DIR")]
    pub runtime_dir: Option<PathBuf>,
}

/// A configuration file to look at or apply.
#[derive(Debug, Args)]
pub struct ConfigFile {
    /// Configuration file; the one the running kernel uses by default.
    #[arg(value_name = "FILE")]
    pub file: Option<PathBuf>,
}

/// Selects the configuration file a kernel runs.
#[derive(Debug, Args)]
pub struct ConfigArg {
    /// Configuration file; config.jsonc in the configuration directory by default.
    #[arg(long, short = 'c', value_name = "FILE")]
    pub config: Option<PathBuf>,
}

/// Subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show the kernel, the network and what needs you on one screen.
    #[command(before_help = examples!("rivulet status", "rivulet status --all"))]
    Status(StatusArgs),
    /// Where a destination goes now, and how its recent flows went.
    #[command(before_help = examples!(
        "rivulet why youtube.com",
        "rivulet why -v youtube.com   # every rule on the way too",
        "rivulet why 8.8.8.8:53 --transport udp",
        "rivulet why --flow 4211",
    ))]
    Why(WhyArgs),
    /// Run the kernel in the foreground.
    #[command(before_help = examples!("rivulet run", "rivulet run -c ./config.jsonc --log-level debug"))]
    Run(RunArgs),
    /// Run the kernel as a child, restarting it when it stops answering.
    #[command(before_help = examples!("rivulet supervise --log-file /var/log/rivulet.log"))]
    Supervise(SuperviseArgs),
    /// Read or change the invoking user's proxy settings, for the service.
    #[cfg(windows)]
    #[command(name = rivulet_tun::PROXY_HELPER, hide = true)]
    UserProxy,
    /// Replace the running kernel with a new executable, keeping the network.
    #[command(before_help = examples!(
        "rivulet upgrade",
        "rivulet upgrade --binary ./target/release/rivulet",
    ))]
    Upgrade(UpgradeArgs),
    /// Check for a signed software update, download it or install it on Linux.
    #[command(before_help = examples!("rivulet update", "rivulet update --download", "rivulet update --install", "rivulet update --install --restart", "rivulet update --automatic off"))]
    Update(UpdateArgs),
    /// Revert the system network changes a crashed kernel left behind.
    #[command(before_help = examples!("sudo rivulet cleanup"))]
    Cleanup,
    /// Show this executable's build.
    #[command(before_help = examples!("rivulet version", "rivulet version --json"))]
    Version,
    /// Print this build's license and third-party notices.
    #[command(before_help = examples!("rivulet licenses"))]
    Licenses,
    /// Show the directories and files in effect.
    #[command(before_help = examples!("rivulet paths", "rivulet paths --config-dir ./etc"))]
    Paths,
    /// Install, remove or inspect the system service.
    #[command(before_help = examples!(
        "sudo rivulet service install -c /usr/local/etc/rivulet/config.jsonc",
        "rivulet service status",
    ))]
    Service(ServiceArgs),
    /// Check, preview, apply and look back on the configuration.
    #[command(before_help = examples!(
        "rivulet config check",
        "rivulet config plan && rivulet config apply",
        "rivulet config history",
    ))]
    Config(ConfigArgs),
    /// Switch between and manage configuration profiles.
    #[command(before_help = examples!("rivulet profiles list", "rivulet profiles select work"))]
    Profiles(ProfileArgs),
    /// Inspect, refresh or take over a provider-managed configuration.
    #[command(before_help = examples!("rivulet managed status", "rivulet managed update"))]
    Managed(ManagedArgs),
    /// Paired devices: pair, look at one, and let one look at this one.
    #[command(before_help = examples!(
        "rivulet devices pair                               # 1. on one computer, home: show a code",
        "rivulet devices join '<code>'                      # 2. on the other, desk: enter it",
        "rivulet devices list                               # 3. on each: what the other is called",
        "rivulet devices allow desk                         # 4. on home: desk may look",
        "rivulet --device home status                       # 5. on desk: look",
        "rivulet devices allow-manage desk                  # 6. on home: desk may also change it",
        "rivulet --device home groups select Proxy tokyo    # 7. on desk: change it",
        "rivulet changes undo                               # 8. on home: undo what desk changed",
        "rivulet devices allow desk                         # 9. on home: looking only again",
        "rivulet devices disallow desk                      # or nothing; `rm` ends the pairing",
    ))]
    Devices(DevicesArgs),
    /// Follow a configuration of a paired device.
    #[command(before_help = examples!("rivulet follow start desk work", "rivulet follow status"))]
    Follow(FollowArgs),
    /// Give a configuration to someone: sealed under a passphrase, or to a device nearby.
    #[command(before_help = examples!(
        "rivulet share seal work.jsonc > work.rivulet",
        "rivulet share open work.rivulet > work.jsonc",
    ))]
    Share(ShareArgs),
    /// What agents and paired devices changed within the last hour, and undoing it.
    #[command(before_help = examples!("rivulet changes list", "rivulet changes undo"))]
    Changes(ChangesArgs),
    /// Temporary modifications stacked on the configuration file.
    #[command(before_help = examples!(
        "rivulet overlays list",
        "rivulet overlays add --for 1h patch.jsonc",
    ))]
    Overlays(OverlayArgs),
    /// Show or change the routing mode.
    #[command(before_help = examples!("rivulet mode", "rivulet mode global"))]
    Mode(ModeArgs),
    /// Show the outbound groups and choose a member.
    #[command(before_help = examples!("rivulet groups list", "rivulet groups list proxy", "rivulet groups select proxy tokyo"))]
    Groups(GroupsArgs),
    /// The nodes: how each performed, and its latency now.
    #[command(before_help = examples!(
        "rivulet nodes list",
        "rivulet nodes test proxy",
        "rivulet nodes show tokyo",
    ))]
    Nodes(NodesArgs),
    /// List, inspect and close flows.
    #[command(before_help = examples!(
        "rivulet flows list",
        "rivulet flows closed --site youtube.com",
        "rivulet flows show 4211",
    ))]
    Flows(FlowsArgs),
    /// The networks the kernel remembers and what it concluded about them.
    #[command(before_help = examples!(
        "rivulet networks list",
        "rivulet networks rename current Home",
        "rivulet networks conclusions",
    ))]
    Networks(NetArgs),
    /// How sites, outbounds, origins and networks performed over time.
    #[command(before_help = examples!(
        "rivulet insight status",
        "rivulet insight problems --since 24h",
        "rivulet insight sites youtube.com",
    ))]
    Insight(InsightArgs),
    /// The route rules, and what those of another file would change.
    #[command(before_help = examples!(
        "rivulet rules list",
        "rivulet rules preview new.jsonc",
    ))]
    Rules(RulesArgs),
    /// Rule sets: their entries and updates.
    #[command(before_help = examples!(
        "rivulet rule-sets list",
        "rivulet rule-sets match youtube.com",
    ))]
    RuleSets(RuleSetArgs),
    /// Node subscriptions.
    #[command(before_help = examples!("rivulet subscriptions list", "rivulet subscriptions update airport"))]
    Subscriptions(SubArgs),
    /// Resolve names through the kernel.
    #[command(before_help = examples!(
        "rivulet dns query youtube.com",
        "rivulet dns query youtube.com --type AAAA",
    ))]
    Dns(DnsArgs),
    /// Connect to a destination now and show which step fails.
    #[command(before_help = examples!("rivulet diagnose youtube.com", "rivulet diagnose 1.1.1.1:53 --transport udp"))]
    Diagnose(DiagnoseArgs),
    /// Tailscale endpoints: status, login, ping, exit node and files.
    #[command(before_help = examples!(
        "rivulet tailscale status",
        "rivulet tailscale ping nas",
        "rivulet tailscale file cp photo.jpg phone:",
    ))]
    Tailscale(TailscaleArgs),
    /// Settings of this device that profiles do not carry.
    #[command(before_help = examples!("rivulet device show", "rivulet device set changes.jsonc"))]
    Device(DeviceArgs),
    /// How traffic reaches the kernel: the system proxy and TUN.
    #[command(before_help = examples!("rivulet capture status", "rivulet capture set tun on"))]
    Capture(CaptureArgs),
    /// Pause the kernel: listen nowhere and capture nothing until resumed.
    #[command(before_help = examples!("rivulet standby status", "rivulet standby on"))]
    Standby(StandbyArgs),
    /// Print the kernel's recent log, or follow it.
    #[command(before_help = examples!(
        "rivulet logs -n 20",
        "rivulet logs --follow --level warn",
        "rivulet logs level debug",
    ))]
    Logs(LogsArgs),
    /// Print the kernel's events until interrupted.
    #[command(before_help = examples!(
        "rivulet events",
        "rivulet events --kind flow_rejected,group_switched",
    ))]
    Events(EventsArgs),
    /// Hash a password for an account of the control interface.
    #[command(before_help = examples!("rivulet passwd"))]
    Passwd,
}

/// `rivulet status`.
#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Include memory details and conclusions the kernel handled or only recorded.
    #[arg(long)]
    pub all: bool,
}

/// `rivulet why`.
#[derive(Debug, Args)]
#[command(group = clap::ArgGroup::new("what").required(true).args(["target", "flow"]))]
pub struct WhyArgs {
    /// Destination host or address, with an optional port (443 by default).
    #[arg(value_name = "HOST[:PORT]", value_parser = parse_target)]
    pub target: Option<String>,
    /// List every rule on the way, up to the one that decides.
    #[arg(long, short = 'v')]
    pub verbose: bool,
    /// Explain an open flow, rule by rule, instead of a destination.
    #[arg(long, value_name = "ID", conflicts_with = "target")]
    pub flow: Option<u64>,
    /// Transport of the destination; by default TCP, and QUIC over UDP where that goes elsewhere.
    #[arg(long, value_enum, requires = "target")]
    pub transport: Option<Transport>,
    /// IP protocol by name or number, for `ip_protocol` conditions.
    #[arg(long, value_name = "PROTOCOL", requires = "target", value_parser = parse_ip_protocol)]
    pub ip_protocol: Option<u8>,
    /// Inbound the destination arrives on, for `inbound` conditions.
    #[arg(long, value_name = "INBOUND", requires = "target")]
    pub inbound: Option<String>,
    /// Resolve the destination when a rule needs its addresses, instead of stopping there.
    #[arg(long, requires = "target")]
    pub resolve: bool,
}

/// `rivulet config`.
#[derive(Debug, Args)]
pub struct ConfigArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: ConfigAction,
}

/// `rivulet config <action>`.
#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Show the running configuration and its provider-owned sections, or a kept generation.
    #[command(before_help = examples!("rivulet config show", "rivulet config show 12"))]
    Show {
        /// Generation, as `rivulet config history` lists them; the running one by default.
        generation: Option<u64>,
        /// Another profile than the one in use.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
    /// Show each effective setting and where its value comes from.
    #[command(before_help = examples!("rivulet config facts"))]
    Facts,
    /// Check a configuration file: the one the running kernel uses, or another.
    #[command(before_help = examples!("rivulet config check", "rivulet config check new.jsonc"))]
    Check(ConfigFile),
    /// Show how a configuration file differs from the running one.
    #[command(before_help = examples!("rivulet config plan new.jsonc", "rivulet config plan --all"))]
    Plan {
        /// The file.
        #[command(flatten)]
        file: ConfigFile,
        /// Also list explicit values and built-in defaults.
        #[arg(long)]
        all: bool,
    },
    /// Apply a configuration file to the running kernel.
    #[command(before_help = examples!("rivulet config apply", "rivulet config apply new.jsonc --policy drain"))]
    Apply(ApplyArgs),
    /// Change the configuration file with a patch, keeping its comments, and apply it.
    #[command(before_help = examples!(
        "rivulet config edit patch.jsonc",
        "rivulet config edit --dry-run --inline '[{\"op\":\"upsert\",\"section\":\"nodes\",\"name\":\"home\",\"value\":{\"name\":\"home\",\"type\":\"socks\",\"server\":\"192.0.2.1:1080\"}}]'",
        "rivulet config edit --inline '[{\"op\":\"insert_rule\",\"section\":\"rules\",\"before\":0,\"value\":{\"domain_suffix\":[\".example.com\"],\"to\":\"direct\"}}]'",
    ))]
    Edit(PatchArgs),
    /// List the configuration generations kept, or the versions of one profile.
    #[command(before_help = examples!("rivulet config history", "rivulet config history --profile work"))]
    History {
        /// The versions of this profile's file, in use or not.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
    /// Go back to what the configuration file held in a kept generation.
    #[command(before_help = examples!("rivulet config rollback 12", "rivulet config rollback 12 --profile work"))]
    Rollback {
        /// Generation to restore, as `rivulet config history` lists them for the same profile.
        generation: u64,
        /// The profile to change; by default the one of that generation, which is then in use.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
        /// What happens to the flows this affects; kept by default.
        #[arg(long, value_enum)]
        policy: Option<Policy>,
        /// Who rolls back, as the history records it.
        #[arg(long, value_name = "NAME")]
        actor: Option<String>,
    },
    /// Print the configuration's JSON Schema, for editors.
    #[command(before_help = examples!("rivulet config schema > rivulet.schema.json"))]
    Schema,
    /// Convert a Clash/mihomo, sing-box or Surge configuration; the report goes to standard error.
    #[command(before_help = examples!(
        "rivulet config import clash.yaml > config.jsonc",
        "rivulet config import https://example.com/sub --write config.jsonc",
    ))]
    Import(ImportArgs),
    /// Convert a legacy profile to portable JSONC.
    #[command(before_help = examples!(
        "rivulet config convert old.json --output config.jsonc",
        "rivulet config convert old.json --json",
    ))]
    Convert {
        /// Legacy configuration file.
        file: PathBuf,
        /// Write the portable JSONC to FILE.
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

/// `rivulet profiles`.
#[derive(Debug, Args)]
pub struct ProfileArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: ProfileAction,
}

/// Operations on complete configuration files.
#[derive(Debug, Subcommand)]
pub enum ProfileAction {
    /// List the profiles.
    #[command(before_help = examples!("rivulet profiles list"))]
    List,
    /// Switch to a saved profile.
    #[command(before_help = examples!("rivulet profiles select work"))]
    Select {
        /// Profile name.
        name: String,
    },
    /// Add a profile: a subscription's address, a file, or a copy of another profile.
    #[command(before_help = examples!(
        "rivulet profiles add https://provider.example.org/sub --select",
        "rivulet profiles add lab --file lab.jsonc",
        "rivulet profiles add travel",
    ))]
    Add {
        /// Profile name, or an address, whose provider names the profile.
        #[arg(value_name = "NAME|URL")]
        profile: String,
        /// Call the one from an address this.
        #[arg(long)]
        name: Option<String>,
        /// Ask the address with this User-Agent.
        #[arg(long)]
        user_agent: Option<String>,
        /// Copy this profile.
        #[arg(long, conflicts_with = "file")]
        from: Option<String>,
        /// Take the content of this file.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Also switch to it.
        #[arg(long)]
        select: bool,
    },
    /// Rename a profile.
    #[command(before_help = examples!("rivulet profiles rename work office"))]
    Rename {
        /// Profile name.
        name: String,
        /// New name.
        new_name: String,
    },
    /// Delete a profile.
    #[command(before_help = examples!("rivulet profiles rm travel"))]
    Rm {
        /// Profile name.
        name: String,
    },
}

/// `rivulet managed`.
#[derive(Debug, Args)]
pub struct ManagedArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: ManagedAction,
}

/// Managed configuration operations.
#[derive(Debug, Subcommand)]
pub enum ManagedAction {
    /// Show the provider, check times, conversion report and last failure.
    #[command(before_help = examples!("rivulet managed status", "rivulet managed status --profile travel"))]
    Status {
        /// Another profile than the one in use.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
    /// Check the provider for new content now.
    #[command(before_help = examples!("rivulet managed update", "rivulet managed update --profile travel"))]
    Update {
        /// Another profile than the one in use.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
    /// Follow the provider's rules and groups again and drop your changes to them.
    #[command(before_help = examples!("rivulet managed hand-back", "rivulet managed hand-back --yes"))]
    HandBack {
        /// Confirm without asking.
        #[arg(long)]
        yes: bool,
        /// Another profile than the one in use.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
    /// Make the provider's rules and groups your own; its nodes keep updating.
    #[command(before_help = examples!("rivulet managed takeover", "rivulet managed takeover --yes"))]
    Takeover {
        /// Confirm without asking.
        #[arg(long)]
        yes: bool,
        /// Another profile than the one in use.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
}

/// `rivulet devices`.
#[derive(Debug, Args)]
pub struct DevicesArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: DevicesAction,
}

/// `rivulet devices <action>`.
#[derive(Debug, Subcommand)]
pub enum DevicesAction {
    /// List the paired devices and how each stands.
    #[command(before_help = examples!("rivulet devices list"))]
    List,
    /// Show a code for one device to scan, and wait until it is paired.
    #[command(before_help = examples!("rivulet devices pair", "rivulet devices pair --for 10m"))]
    Pair {
        /// How long the code holds, at most 10m.
        #[arg(long = "for", value_name = "DURATION", value_parser = parse_duration, default_value = "5m")]
        for_ms: u64,
    },
    /// Pair with the device whose code this is.
    #[command(before_help = examples!(
        "rivulet devices join 'rivulet://pair?v=1&k=...'",
        "rivulet devices join 'rivulet://pair?v=1&k=...' --follow",
    ))]
    Join {
        /// The code's text; - reads it from standard input.
        code: String,
        /// What to call this device there; its system name by default.
        #[arg(long)]
        name: Option<String>,
        /// Pair to follow a configuration of that device, which allows it.
        #[arg(long)]
        follow: bool,
    },
    /// Give a paired device another name on this one.
    #[command(before_help = examples!("rivulet devices rename iPhone phone"))]
    Rename {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
        /// New name; empty for the one it gave itself.
        new_name: String,
    },
    /// Remove a paired device: it is disconnected and refused from then on.
    #[command(before_help = examples!("rivulet devices rm phone"))]
    Rm {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
    },
    /// Let a paired device look at this one and no more, until `disallow`.
    #[command(before_help = examples!("rivulet devices allow desk"))]
    Allow {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
    },
    /// Let a paired device look at this one and change its nodes, rules and profile.
    #[command(before_help = examples!(
        "rivulet devices allow-manage desk         # says what desk can do then, and asks",
        "rivulet devices allow-manage desk --yes   # in a script",
        "rivulet devices allow desk                # back to looking only",
    ))]
    AllowManage {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
        /// Confirm without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Stop letting a paired device look at this one or change it.
    #[command(before_help = examples!("rivulet devices disallow desk"))]
    Disallow {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
    },
    /// Let a paired device follow the configurations of this one.
    #[command(before_help = examples!("rivulet devices allow-follow desk"))]
    AllowFollow {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
    },
    /// Stop letting a paired device follow; it keeps what it has.
    #[command(before_help = examples!("rivulet devices disallow-follow desk"))]
    DisallowFollow {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
    },
    /// List the configurations of a paired device that can be followed.
    #[command(before_help = examples!("rivulet devices profiles desk"))]
    Profiles {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
    },
}

/// `rivulet follow`.
#[derive(Debug, Args)]
pub struct FollowArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: FollowAction,
}

/// `rivulet follow <action>`.
#[derive(Debug, Subcommand)]
pub enum FollowAction {
    /// Show how following goes for the profile in use, and what is left out.
    #[command(before_help = examples!("rivulet follow status"))]
    Status,
    /// Follow a configuration of a paired device as a new profile here.
    #[command(before_help = examples!(
        "rivulet follow start desk work",
        "rivulet follow start desk work --name desk-work --select",
    ))]
    Start {
        /// The device.
        // One's identifier may begin with a hyphen.
        #[arg(allow_hyphen_values = true)]
        device: String,
        /// The configuration's name there.
        profile: String,
        /// The new profile's name; the same as there by default.
        #[arg(long)]
        name: Option<String>,
        /// Also switch to it.
        #[arg(long)]
        select: bool,
    },
    /// Ask the device for a newer version now.
    #[command(before_help = examples!("rivulet follow update"))]
    Update,
    /// Stop following and keep the profile as it is now.
    #[command(before_help = examples!("rivulet follow stop", "rivulet follow stop work"))]
    Stop {
        /// The profile; the one in use by default.
        name: Option<String>,
    },
}

/// `rivulet mode`.
#[derive(Debug, Args)]
pub struct ModeArgs {
    /// Mode to switch to, as `mode` rule conditions name it; shows the modes when omitted.
    pub mode: Option<String>,
    /// Who changes it, as `mode_changed` events report.
    #[arg(long, value_name = "NAME", requires = "mode")]
    pub actor: Option<String>,
}

/// `rivulet groups`.
#[derive(Debug, Args)]
pub struct GroupsArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: GroupsAction,
}

/// `rivulet groups <action>`.
#[derive(Debug, Subcommand)]
pub enum GroupsAction {
    /// List groups and member counts, or one group's members, choices and latency.
    #[command(before_help = examples!("rivulet groups list", "rivulet groups list proxy"))]
    List {
        /// Show the members of this group in configuration order.
        group: Option<String>,
    },
    /// Choose the member of a manual group.
    #[command(before_help = examples!("rivulet groups select proxy tokyo"))]
    Select {
        /// Group name.
        group: String,
        /// Member name.
        member: String,
        /// What happens to flows through the previous member; the group's setting by default.
        #[arg(long, value_enum)]
        policy: Option<Policy>,
    },
}

/// `rivulet nodes`.
#[derive(Debug, Args)]
pub struct NodesArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: NodesAction,
}

/// `rivulet nodes <action>`.
#[derive(Debug, Subcommand)]
pub enum NodesAction {
    /// List every node: how it did over recent days, then the ones not used.
    #[command(before_help = examples!("rivulet nodes list", "rivulet nodes list --subscription airport --days 14"))]
    List {
        /// Only the nodes of this subscription.
        #[arg(long, value_name = "NAME")]
        subscription: Option<String>,
        /// Local days up to today, 1 to 35.
        #[arg(long, value_name = "N", default_value_t = 7)]
        days: u32,
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
    },
    /// Measure the latency of nodes now.
    #[command(before_help = examples!("rivulet nodes test", "rivulet nodes test proxy -v"))]
    Test(TestArgs),
    /// Show one node by day and by local hour.
    #[command(before_help = examples!("rivulet nodes show tokyo", "rivulet nodes show airport/香港01 --days 3"))]
    Show {
        /// Node name.
        name: String,
        /// Local days up to today, 1 to 35.
        #[arg(long, value_name = "N", default_value_t = 7)]
        days: u32,
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
    },
}

/// `rivulet flows`.
#[derive(Debug, Args)]
pub struct FlowsArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: FlowsAction,
}

/// `rivulet flows <action>`.
#[derive(Debug, Subcommand)]
pub enum FlowsAction {
    /// List the open flows.
    #[command(before_help = examples!(
        "rivulet flows list",
        "rivulet flows list --fastest --limit 10",
        "rivulet flows list --via proxy --timing",
    ))]
    List {
        /// Which flows.
        #[command(flatten)]
        filter: FlowFilterArgs,
        /// Which page.
        #[command(flatten)]
        page: FlowPageArgs,
        /// Fastest first, by speed over the last second.
        #[arg(long)]
        fastest: bool,
        /// Columns.
        #[command(flatten)]
        columns: FlowColumns,
    },
    /// List recently closed flows, newest first; with a period, of the last hour.
    #[command(before_help = examples!(
        "rivulet flows closed",
        "rivulet flows closed --since 30m --site youtube.com",
    ))]
    Closed {
        /// Which flows.
        #[command(flatten)]
        filter: FlowFilterArgs,
        /// Which page.
        #[command(flatten)]
        page: FlowPageArgs,
        /// Those that ended in it; the last hour is kept.
        #[command(flatten)]
        period: PeriodArgs,
        /// Columns.
        #[command(flatten)]
        columns: FlowColumns,
    },
    /// List recently rejected flows, newest first.
    #[command(before_help = examples!("rivulet flows rejected", "rivulet flows rejected --app Safari"))]
    Rejected {
        /// Which flows.
        #[command(flatten)]
        filter: FlowFilterArgs,
        /// Which page.
        #[command(flatten)]
        page: FlowPageArgs,
        /// Show every column.
        #[arg(long)]
        wide: bool,
    },
    /// Show everything the kernel saw of one flow.
    #[command(before_help = examples!("rivulet flows show 4211"))]
    Show {
        /// Flow identifier, as listed.
        id: u64,
    },
    /// Close open flows: the ones named, or every one the filters match.
    #[command(before_help = examples!(
        "rivulet flows close 4211",
        "rivulet flows close --site youtube.com",
        "rivulet flows close --app com.apple.Safari --via tokyo",
    ))]
    Close(CloseArgs),
    /// Count the kept flows by origin or by target, each split by the other.
    #[command(before_help = examples!(
        "rivulet flows count",
        "rivulet flows count --by target --since 10m",
    ))]
    Count {
        /// What to group by.
        #[arg(long, value_enum, default_value_t = AxisArg::Origin)]
        by: AxisArg,
        /// Only flows on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
        /// Only flows open in it.
        #[command(flatten)]
        period: PeriodArgs,
        /// Leave out the kernel's own flows.
        #[arg(long)]
        no_rivulet: bool,
        /// Show at most this many groups.
        #[arg(long, default_value_t = 100)]
        limit: u32,
        /// Show every column.
        #[arg(long)]
        wide: bool,
    },
}

/// The column sets of flow lists. They add up: each one given adds its columns.
#[derive(Debug, Args)]
pub struct FlowColumns {
    /// Show how long each stage of setting up the flows took.
    #[arg(long)]
    pub timing: bool,
    /// Show the speed and stalls of each direction.
    #[arg(long)]
    pub transfer: bool,
    /// Show every column.
    #[arg(long)]
    pub wide: bool,
}

fn parse_session(value: &str) -> Result<FlowSessionKey, String> {
    let invalid = "expected ID@MS from flows show (session number and establishment time)";
    let (id, at) = value.split_once('@').ok_or(invalid)?;
    Ok(FlowSessionKey {
        id: id.parse().map_err(|_| invalid)?,
        established_ms: at.parse().map_err(|_| invalid)?,
    })
}

/// `rivulet flows close`.
#[derive(Debug, Args)]
pub struct CloseArgs {
    /// Flow identifiers, as listed.
    #[arg(
        value_name = "ID",
        required_unless_present = "FlowFilterArgs",
        conflicts_with = "FlowFilterArgs"
    )]
    pub ids: Vec<u64>,
    /// Which flows.
    #[command(flatten)]
    pub filter: FlowFilterArgs,
}

/// A page of a flow list.
#[derive(Debug, Args)]
pub struct FlowPageArgs {
    /// Skip this many matching flows.
    #[arg(long, default_value_t = 0)]
    pub offset: u64,
    /// Show at most this many flows.
    #[arg(long, default_value_t = 100)]
    pub limit: u32,
}

/// Which flows a command is about; without a filter, all of them.
#[derive(Debug, Args)]
pub struct FlowFilterArgs {
    /// Session from flows show. Closed flows include session signals.
    #[arg(long, value_name = "ID@MS", value_parser = parse_session)]
    pub session: Option<FlowSessionKey>,
    /// Only flows from this app: an Android package, a macOS bundle identifier or an executable.
    #[arg(long, value_name = "APP")]
    pub app: Option<String>,
    /// Only flows to this site (registrable domain) or exact destination IP address.
    #[arg(long, value_name = "SITE")]
    pub site: Option<String>,
    /// Only flows routed to this outbound.
    #[arg(long, value_name = "OUTBOUND")]
    pub via: Option<String>,
    /// Only flows admitted by this inbound.
    #[arg(long, value_name = "INBOUND")]
    pub inbound: Option<String>,
    /// Only flows on this network, by name or identifier.
    #[arg(long, value_name = "NETWORK")]
    pub network: Option<String>,
    /// Only flows of this transport.
    #[arg(long, value_enum)]
    pub transport: Option<Transport>,
    /// Only flows from this kind of origin.
    #[arg(long, value_enum)]
    pub origin_kind: Option<OriginKindArg>,
    /// Only flows from this origin, as `rivulet flows count` lists it.
    #[arg(long, value_name = "KEY")]
    pub origin: Option<String>,
    /// Only flows to this target, as `rivulet flows count --by target` lists it.
    #[arg(long, value_name = "KEY")]
    pub target: Option<String>,
    /// Only flows with a recorded stall or a lasting drop in speed.
    #[arg(long)]
    pub stalled: bool,
}

/// `rivulet networks`.
#[derive(Debug, Args)]
pub struct NetArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: NetAction,
}

/// `rivulet networks <action>`.
#[derive(Debug, Subcommand)]
pub enum NetAction {
    /// List the networks the kernel remembers, the current one first.
    #[command(before_help = examples!("rivulet networks list", "rivulet networks list --wide"))]
    List {
        /// Show every column.
        #[arg(long)]
        wide: bool,
    },
    /// Name a network, or drop its name; names stay on this device.
    #[command(before_help = examples!("rivulet networks rename current Home", "rivulet networks rename Home --clear"))]
    Rename {
        /// The network, by name or identifier, or `current`.
        network: String,
        /// The name, at most 64 characters.
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        name: Option<String>,
        /// Drop the name: the Wi-Fi name, or the kind and gateway, name it again.
        #[arg(long)]
        clear: bool,
    },
    /// List what the kernel concluded about the networks and the paths through them.
    #[command(before_help = examples!("rivulet networks conclusions", "rivulet networks conclusions --wide"))]
    Conclusions {
        /// Show every column.
        #[arg(long)]
        wide: bool,
    },
    /// Forget what the kernel concluded about a network's or a node's path, so it tests again.
    #[command(before_help = examples!("rivulet networks clear current", "rivulet networks clear Home ipv6-unreachable", "rivulet networks clear tokyo"))]
    Clear {
        /// Network (by name, or `current`) or node.
        on: String,
        /// Only this conclusion; every one on it by default.
        #[arg(value_enum)]
        conclusion: Option<PathConclusion>,
    },
    /// Send every flow direct for ten minutes so a captive portal's login page loads.
    #[command(before_help = examples!("rivulet networks bypass-portal"))]
    BypassPortal,
}

/// A conclusion `rivulet networks clear` can forget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PathConclusion {
    /// IPv6 unreachable.
    Ipv6Unreachable,
    /// QUIC unreachable.
    QuicUnreachable,
    /// Large packets lost.
    MtuBlackhole,
    /// Needs a web login.
    CaptivePortal,
    /// Suspect DNS answers.
    SuspectDns,
}

/// `rivulet insight`.
#[derive(Debug, Args)]
pub struct InsightArgs {
    /// What to show.
    #[command(subcommand)]
    pub action: InsightAction,
}

/// `rivulet insight <action>`.
#[derive(Debug, Subcommand)]
pub enum InsightAction {
    /// A period at a glance, 24 whole hours by default: traffic, the router and the problems.
    #[command(before_help = examples!(
        "rivulet insight status",
        "rivulet insight status --since 20:00 --until 22:00",
    ))]
    Status {
        /// Which period.
        #[command(flatten)]
        period: PeriodArgs,
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
    },
    /// What was slow or failed, when and where, over 35 days by default; one with its evidence.
    #[command(before_help = examples!(
        "rivulet insight problems --since 24h",
        "rivulet insight problems 12",
    ))]
    Problems {
        /// One problem, by its number.
        #[arg(conflicts_with_all = ["since", "until", "network"])]
        id: Option<u64>,
        /// Those that ran in it.
        #[command(flatten)]
        period: PeriodArgs,
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
    },
    /// The sites flows went to and how fast they answered, over 24 whole hours by default; one by outbound.
    #[command(before_help = examples!(
        "rivulet insight sites",
        "rivulet insight sites youtube.com --since 7d",
    ))]
    Sites {
        /// One site, such as youtube.com: the way to it through each outbound.
        site: Option<String>,
        /// Which period.
        #[command(flatten)]
        period: PeriodArgs,
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
        /// Only what went through this outbound.
        #[arg(long, value_name = "OUTBOUND", conflicts_with = "site")]
        via: Option<String>,
        /// Show at most this many sites.
        #[arg(long, default_value_t = 30, conflicts_with = "site")]
        limit: u32,
    },
    /// The outbounds flows took and their round trips, over 24 whole hours by default; one as it went.
    #[command(before_help = examples!(
        "rivulet insight outbounds",
        "rivulet insight outbounds tokyo --since 20:00 --until 22:00",
    ))]
    Outbounds {
        /// One outbound, with its round trip over the period.
        outbound: Option<String>,
        /// Which period.
        #[command(flatten)]
        period: PeriodArgs,
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
    },
    /// Where flows went over 24 hours by default: sites, local networks, tailnet peers, addresses.
    #[command(before_help = examples!(
        "rivulet insight targets",
        "rivulet insight targets youtube.com --since 7d",
    ))]
    Targets {
        /// One target, by outbound.
        target: Option<String>,
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
        /// Which period.
        #[command(flatten)]
        period: PeriodArgs,
    },
    /// Who opened flows over 24 hours by default: apps, system processes, other devices, the kernel.
    #[command(before_help = examples!("rivulet insight origins", "rivulet insight origins --since 7d"))]
    Origins {
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
        /// Which period.
        #[command(flatten)]
        period: PeriodArgs,
        /// Show every column.
        #[arg(long)]
        wide: bool,
    },
    /// Compare the networks over 7 days by default: the same nodes' round trips and failures.
    #[command(before_help = examples!("rivulet insight networks", "rivulet insight networks --since 30d"))]
    Networks {
        /// Which period.
        #[command(flatten)]
        period: PeriodArgs,
        /// Show every column.
        #[arg(long)]
        wide: bool,
    },
    /// TUN routing loop incidents over the last seven days, latest first.
    #[command(before_help = examples!("rivulet insight incidents", "rivulet --json insight incidents --since 1d"))]
    Incidents {
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
        /// Those alerted from then on: this long ago, or a local time. Counts are the whole incident's.
        #[arg(long, value_name = "WHEN", value_parser = parse_when)]
        since: Option<When>,
    },
    /// Review the failed flows of 15 minutes by default, their peers and seven-day session counts.
    #[command(before_help = examples!("rivulet insight review", "rivulet --json insight review --since 1h"))]
    Review {
        /// Which period.
        #[command(flatten)]
        period: PeriodArgs,
    },
    /// The events of the last hour, oldest first: network changes, conclusions, switches.
    #[command(before_help = examples!("rivulet insight timeline", "rivulet insight timeline --since 1d"))]
    Timeline {
        /// Only on this network, by name or identifier.
        #[arg(long, value_name = "NETWORK")]
        network: Option<String>,
        /// Which period.
        #[command(flatten)]
        period: PeriodArgs,
    },
    /// Traffic since the kernel started, or by the hour from some time ago.
    #[command(before_help = examples!("rivulet insight traffic", "rivulet insight traffic --since 24h"))]
    Traffic {
        /// List its hours; kept for 35 days.
        #[command(flatten)]
        period: PeriodArgs,
        /// Also show the kernel's own counters.
        #[arg(long)]
        wide: bool,
    },
    /// Print everything insight keeps as one JSON document, without addresses.
    #[command(before_help = examples!("rivulet insight export > insight.json"))]
    Export,
    /// Write a diagnostic report of a period, with private values replaced by codes.
    #[command(before_help = examples!(
        "rivulet insight report",
        "rivulet insight report --since 24h --keep domains -o report.jsonl",
    ))]
    Report(ReportArgs),
}

/// `rivulet rules`.
#[derive(Debug, Args)]
pub struct RulesArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: RulesAction,
}

/// `rivulet rules <action>`.
#[derive(Debug, Subcommand)]
pub enum RulesAction {
    /// List the rules in order, how often each matched and when last.
    #[command(before_help = examples!("rivulet rules list"))]
    List,
    /// Which kept flows another configuration's rules would route differently.
    #[command(before_help = examples!("rivulet rules preview new.jsonc"))]
    Preview {
        /// Configuration file whose rules to try.
        file: PathBuf,
    },
}

/// `rivulet rule-sets`.
#[derive(Debug, Args)]
pub struct RuleSetArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: RuleSetAction,
}

/// `rivulet rule-sets <action>`.
#[derive(Debug, Subcommand)]
pub enum RuleSetAction {
    /// List the rule sets, their entries and the update schedule.
    #[command(before_help = examples!("rivulet rule-sets list", "rivulet rule-sets list --wide"))]
    List {
        /// Show every column.
        #[arg(long)]
        wide: bool,
    },
    /// Download remote rule sets and re-read local ones now; every one by default.
    #[command(before_help = examples!("rivulet rule-sets update", "rivulet rule-sets update geosite-ads"))]
    Update {
        /// Rule-set names.
        names: Vec<String>,
    },
    /// Show which entries of the loaded rule sets a domain or an address matches.
    #[command(before_help = examples!("rivulet rule-sets match youtube.com", "rivulet rule-sets match 1.1.1.1"))]
    Match {
        /// A domain name or an IP address.
        target: String,
    },
}

/// `rivulet subscriptions`.
#[derive(Debug, Args)]
pub struct SubArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: SubAction,
}

/// `rivulet subscriptions <action>`.
#[derive(Debug, Subcommand)]
pub enum SubAction {
    /// List the node subscriptions.
    #[command(before_help = examples!("rivulet subscriptions list"))]
    List {
        /// Another profile than the one in use.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
    /// Download or re-read one node subscription now.
    #[command(before_help = examples!("rivulet subscriptions update airport"))]
    Update {
        /// Subscription name.
        name: String,
        /// Another profile than the one in use.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
}

/// `rivulet dns`.
#[derive(Debug, Args)]
pub struct DnsArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: DnsAction,
}

/// `rivulet dns <action>`.
#[derive(Debug, Subcommand)]
pub enum DnsAction {
    /// Resolve a name and show the hosts entry or the DNS rule and server that answered.
    #[command(before_help = examples!("rivulet dns query youtube.com", "rivulet dns query youtube.com --type HTTPS"))]
    Query(DnsQueryArgs),
}

/// `rivulet dns query`.
#[derive(Debug, Args)]
pub struct DnsQueryArgs {
    /// Name to resolve.
    pub domain: String,
    /// Record type, such as A, AAAA or HTTPS.
    #[arg(long = "type", value_name = "TYPE", default_value = "A")]
    pub query_type: String,
    /// Why the query is made, for `origin` conditions of DNS rules.
    #[arg(long, value_enum)]
    pub origin: Option<OriginArg>,
}

/// `rivulet diagnose`.
#[derive(Debug, Args)]
pub struct DiagnoseArgs {
    /// Domain or IP address, with an optional port (443 by default).
    #[arg(value_name = "HOST[:PORT]", value_parser = parse_target)]
    pub target: String,
    /// Transport to diagnose.
    #[arg(long, value_enum, default_value_t = DiagnoseTransport::Tcp)]
    pub transport: DiagnoseTransport,
    /// Inbound to route from.
    #[arg(long, value_name = "INBOUND")]
    pub inbound: Option<String>,
}

/// `rivulet device`.
#[derive(Debug, Args)]
pub struct DeviceArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: DeviceAction,
}

/// `rivulet device <action>`.
#[derive(Debug, Subcommand)]
pub enum DeviceAction {
    /// Show the device settings.
    #[command(before_help = examples!("rivulet device show"))]
    Show,
    /// Change device settings by item from a JSONC file; null clears an item.
    #[command(before_help = examples!("rivulet device set changes.jsonc"))]
    Set {
        /// File of top-level changes.
        file: PathBuf,
        /// Refuse to overwrite a different generation.
        #[arg(long, value_name = "GENERATION")]
        base: Option<u64>,
    },
}

/// `rivulet capture`.
#[derive(Debug, Args)]
pub struct CaptureArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: CaptureAction,
}

/// `rivulet capture <action>`.
#[derive(Debug, Subcommand)]
pub enum CaptureAction {
    /// Show what is asked for and what is in effect.
    #[command(before_help = examples!("rivulet capture status"))]
    Status,
    /// Turn the system proxy or TUN on or off.
    #[command(before_help = examples!(
        "rivulet capture set tun on",
        "rivulet capture set system-proxy on --inbound mixed-in",
    ))]
    Set {
        /// Which way.
        #[arg(value_enum)]
        way: CaptureWay,
        /// On or off.
        #[arg(value_enum)]
        state: Switch,
        /// Mixed or HTTP inbound for the system proxy.
        #[arg(long, value_name = "INBOUND")]
        inbound: Option<String>,
    },
}

/// `rivulet standby`.
#[derive(Debug, Args)]
pub struct StandbyArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: StandbyAction,
}

/// `rivulet standby <action>`.
#[derive(Debug, Subcommand)]
pub enum StandbyAction {
    /// Show whether the kernel is on standby.
    #[command(before_help = examples!("rivulet standby status"))]
    Status,
    /// Stop listening and capturing; only the control interface answers, across restarts.
    #[command(before_help = examples!("rivulet standby on"))]
    On,
    /// Listen and capture again.
    #[command(before_help = examples!("rivulet standby off"))]
    Off,
}

/// `rivulet import`.
#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Preview a new profile from JSON on standard input; with --json -.
    #[arg(long, hide = true, conflicts_with_all = ["user_agent", "write"])]
    pub first_profile: bool,
    /// Source file or HTTP(S) URL.
    pub source: String,
    /// HTTP user agent for a URL source.
    #[arg(long, value_name = "TEXT")]
    pub user_agent: Option<String>,
    /// Replace the imported sections of an existing JSONC file.
    #[arg(long, value_name = "FILE")]
    pub write: Option<PathBuf>,
}

/// `rivulet share`.
#[derive(Debug, Args)]
pub struct ShareArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: ShareAction,
}

/// `rivulet share <action>`.
#[derive(Debug, Subcommand)]
pub enum ShareAction {
    /// Seal a configuration under a new passphrase, for any other app to carry.
    #[command(before_help = examples!("rivulet share seal work.jsonc > work.rivulet"))]
    Seal {
        /// Configuration file, or `-` for standard input.
        #[arg(value_name = "FILE")]
        file: PathBuf,
        /// Name it is given on the other side; the file's by default.
        #[arg(long)]
        name: Option<String>,
    },
    /// Open a sealed configuration with its passphrase, and print it.
    #[command(before_help = examples!("rivulet share open work.rivulet > work.jsonc"))]
    Open {
        /// File with it or the message it came in, or `-` for standard input.
        #[arg(value_name = "FILE")]
        file: PathBuf,
    },
    /// Offer and accept configurations on the local network: JSON lines, for apps.
    #[command(before_help = examples!("rivulet share nearby --name Desk"))]
    Nearby {
        /// This device's name for the others.
        #[arg(long)]
        name: String,
    },
}

/// `rivulet tailscale`.
#[derive(Debug, Args)]
pub struct TailscaleArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: TailscaleAction,
}

/// `rivulet tailscale <action>`.
#[derive(Debug, Subcommand)]
pub enum TailscaleAction {
    /// Show the login state, this device and its peers.
    #[command(before_help = examples!("rivulet tailscale status", "rivulet tailscale status ts"))]
    Status {
        /// Only this endpoint; every Tailscale endpoint by default.
        #[arg(value_name = "ENDPOINT")]
        endpoint: Option<String>,
    },
    /// Log in now and wait until the device runs, or print the approval URL.
    #[command(before_help = examples!("rivulet tailscale login", "rivulet tailscale login --no-wait"))]
    Login {
        /// The endpoint; may be omitted when there is only one.
        #[arg(value_name = "ENDPOINT")]
        endpoint: Option<String>,
        /// Print the state and the URL without waiting for the approval.
        #[arg(long)]
        no_wait: bool,
    },
    /// Ping a device of the tailnet by MagicDNS name, device name or address.
    #[command(before_help = examples!("rivulet tailscale ping nas", "rivulet tailscale ping nas --type icmp -c 5"))]
    Ping {
        /// The device.
        peer: String,
        /// How: disco shows the path; tsmp and icmp go inside the tunnel.
        #[arg(long = "type", value_enum, default_value_t = PingType::Disco)]
        kind: PingType,
        /// How many pings, a second apart.
        #[arg(long, short = 'c', default_value_t = 1)]
        count: u32,
        /// The endpoint; may be omitted when there is only one.
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// Choose the exit node, over the device's `exit_node` setting, until --clear.
    #[command(before_help = examples!(
        "rivulet tailscale exit-node nas",
        "rivulet tailscale exit-node --none",
        "rivulet tailscale exit-node --clear",
    ))]
    ExitNode {
        /// The peer to use.
        #[arg(required_unless_present_any = ["clear", "none"], conflicts_with_all = ["clear", "none"])]
        node: Option<String>,
        /// Use no exit node, even when the device settings name one.
        #[arg(long)]
        none: bool,
        /// Drop the choice: the device's `exit_node` setting applies again.
        #[arg(long)]
        clear: bool,
        /// The endpoint; may be omitted when there is only one.
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// Send files to devices of the tailnet and get the files they sent (Taildrop).
    #[command(before_help = examples!(
        "rivulet tailscale file cp photo.jpg phone:",
        "rivulet tailscale file get ~/Downloads",
    ))]
    File {
        /// What to do.
        #[command(subcommand)]
        action: FileAction,
    },
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(crate) enum DiagnoseTransport {
    Tcp,
    Udp,
}

impl DiagnoseTransport {
    /// As written on the command line; TCP goes without saying.
    pub fn name(self) -> Option<&'static str> {
        matches!(self, Self::Udp).then_some("udp")
    }
}

impl From<DiagnoseTransport> for rivulet_control::types::DiagnoseNetwork {
    fn from(network: DiagnoseTransport) -> Self {
        match network {
            DiagnoseTransport::Tcp => Self::Tcp,
            DiagnoseTransport::Udp => Self::Udp,
        }
    }
}

/// `rivulet capture set <way>`.
#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
pub(crate) enum CaptureWay {
    #[value(name = "system-proxy", alias = "system_proxy")]
    SystemProxy,
    Tun,
}

/// `rivulet capture set <way> <on|off>`.
#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum PingType {
    /// Disco, over the direct path and DERP: shows how the device is reached.
    Disco,
    /// TSMP inside the WireGuard tunnel.
    Tsmp,
    /// ICMP echo inside the tunnel.
    Icmp,
    /// An HTTP request to the device's peerAPI.
    Peerapi,
}

/// `rivulet tailscale file <action>`.
#[derive(Debug, Subcommand)]
pub enum FileAction {
    /// Send files to a device named by MagicDNS name, device name or address, then a colon.
    #[command(before_help = examples!(
        "rivulet tailscale file cp photo.jpg notes.txt phone:",
        "rivulet tailscale file cp --targets",
    ))]
    Cp {
        /// The files, then the device followed by a colon.
        #[arg(value_name = "FILE... DEVICE:")]
        args: Vec<String>,
        /// List the devices files can be sent to, instead of sending.
        #[arg(long)]
        targets: bool,
        /// The name the device saves the file under (one file only).
        #[arg(long)]
        name: Option<String>,
        /// The endpoint; may be omitted when there is only one.
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// Move the files sent to this device into a directory.
    #[command(before_help = examples!(
        "rivulet tailscale file get ~/Downloads",
        "rivulet tailscale file get --loop ~/Inbox",
    ))]
    Get {
        /// Where to put the files.
        directory: PathBuf,
        /// Wait for a file to arrive when none is waiting.
        #[arg(long)]
        wait: bool,
        /// Keep running and move files as they arrive.
        #[arg(long = "loop")]
        keep: bool,
        /// What to do when the directory has a file of that name.
        #[arg(long, value_enum, default_value_t = Conflict::Skip)]
        conflict: Conflict,
        /// The endpoint; every Tailscale endpoint by default.
        #[arg(long)]
        endpoint: Option<String>,
    },
}

/// `rivulet tailscale file get --conflict`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Conflict {
    /// Leave the received file in the inbox and report it.
    Skip,
    /// Replace the existing file.
    Overwrite,
    /// Save it under the next free name, `name (1).ext`.
    Rename,
}

/// `rivulet logs`.
#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct LogsArgs {
    /// Change what the kernel keeps instead of printing.
    #[command(subcommand)]
    pub action: Option<LogsAction>,
    /// Keep printing new entries until interrupted.
    #[arg(long, short = 'f')]
    pub follow: bool,
    /// Only entries of this level and more severe ones.
    #[arg(long, value_enum)]
    pub level: Option<LogLevelArg>,
    /// How many recent entries to print first.
    #[arg(long, short = 'n', value_name = "COUNT", default_value_t = 100)]
    pub lines: u32,
}

/// `rivulet logs <action>`.
#[derive(Debug, Subcommand)]
pub enum LogsAction {
    /// Change the least severe level the kernel keeps, until the next change or restart.
    #[command(before_help = examples!("rivulet logs level debug", "rivulet logs level default"))]
    Level {
        /// The level to keep from now on.
        level: LevelChoice,
    },
}

/// A level to keep, or the kernel's starting one.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum LevelChoice {
    /// Failures.
    Error,
    /// Also warnings.
    Warn,
    /// Also lifecycle and configuration changes.
    Info,
    /// Also every flow.
    Debug,
    /// Everything.
    Trace,
    /// The level the kernel started with.
    Default,
}
impl LevelChoice {
    /// The level to set; `None` for the kernel's starting one.
    pub fn level(self) -> Option<rivulet_control::types::LogLevel> {
        use rivulet_control::types::LogLevel;
        match self {
            Self::Error => Some(LogLevel::Error),
            Self::Warn => Some(LogLevel::Warn),
            Self::Info => Some(LogLevel::Info),
            Self::Debug => Some(LogLevel::Debug),
            Self::Trace => Some(LogLevel::Trace),
            Self::Default => None,
        }
    }
}

/// Log levels of `rivulet logs`, most severe first.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum LogLevelArg {
    /// Failures.
    Error,
    /// Also warnings.
    Warn,
    /// Also lifecycle and configuration changes.
    Info,
    /// Also every flow.
    Debug,
    /// Everything.
    Trace,
}
impl From<LogLevelArg> for rivulet_control::types::LogLevel {
    fn from(l: LogLevelArg) -> Self {
        match l {
            LogLevelArg::Error => Self::Error,
            LogLevelArg::Warn => Self::Warn,
            LogLevelArg::Info => Self::Info,
            LogLevelArg::Debug => Self::Debug,
            LogLevelArg::Trace => Self::Trace,
        }
    }
}

/// Seconds for an admitted proxy connection to finish on ordinary exit.
pub(crate) const DEFAULT_SHUTDOWN_TIMEOUT: u64 = 1;

/// `rivulet run`.
#[derive(Debug, Args)]
pub struct RunArgs {
    #[arg(long, hide = true, value_parser = ["ios"])]
    pub shape: Option<String>,
    /// Configuration file selection.
    #[command(flatten)]
    pub config: ConfigArg,
    /// Most verbose log level written to standard error.
    #[arg(long, value_enum, env = "RIVULET_LOG_LEVEL", default_value_t = LogLevel::Info)]
    pub log_level: LogLevel,
    /// Seconds to wait for open flows to finish after SIGINT or SIGTERM.
    #[arg(long, value_name = "SECONDS", default_value_t = DEFAULT_SHUTDOWN_TIMEOUT)]
    pub shutdown_timeout: u64,
    /// Also let the user at the console use the control socket (macOS).
    #[arg(long)]
    pub allow_console_user: bool,
    /// Stop as on SIGTERM when this process, the parent, exits.
    #[arg(long, value_name = "PID", hide = true)]
    pub supervisor_pid: Option<u32>,
    /// Take over from the running kernel listening on this socket (an upgrade).
    #[arg(long, value_name = "PATH", hide = true)]
    pub takeover: Option<PathBuf>,
}

/// `rivulet update`.
#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Download and verify the package, then print where it is.
    #[arg(long)]
    pub download: bool,
    /// On Linux, download, verify and install the update, keeping connections when possible.
    #[arg(long)]
    pub install: bool,
    /// With --install, allow a restart if the two kernels cannot hand over.
    #[arg(long, requires = "install")]
    pub restart: bool,
    /// Turn the daily check of the running kernel on or off.
    #[arg(long, value_enum, value_name = "on|off", conflicts_with_all = ["download", "install"])]
    pub automatic: Option<Switch>,
}

/// `rivulet upgrade`.
#[derive(Debug, Args)]
pub struct UpgradeArgs {
    /// The executable to run; the file the kernel was started from by default.
    #[arg(long, value_name = "PATH")]
    pub binary: Option<PathBuf>,
    /// Seconds the old process keeps finishing its connections.
    #[arg(long, value_name = "SECONDS", default_value_t = 600)]
    pub drain_timeout: u64,
    /// Seconds the new process has to start and be ready.
    #[arg(long, value_name = "SECONDS", default_value_t = 60)]
    pub ready_timeout: u64,
    /// Install the trusted executable from --binary as the service's program first.
    #[arg(long, requires = "binary")]
    pub install: bool,
    /// With --install: restart on the new program instead of handing over.
    #[arg(long, requires = "install")]
    pub restart: bool,
}

/// `rivulet supervise`.
#[derive(Debug, Args)]
pub struct SuperviseArgs {
    /// Arguments of the supervised `rivulet run`.
    #[command(flatten)]
    pub run: RunArgs,
    /// Seconds between checks of a running kernel.
    #[arg(long, value_name = "SECONDS", default_value_t = 20)]
    pub check_interval: u64,
    /// A check without an answer for this many seconds means the kernel hangs.
    #[arg(long, value_name = "SECONDS", default_value_t = 10)]
    pub hang_timeout: u64,
    /// A new kernel must answer within this many seconds.
    #[arg(long, value_name = "SECONDS", default_value_t = 120)]
    pub start_timeout: u64,
    /// Milliseconds before the first restart; doubles with each failure, up to a minute.
    #[arg(long, value_name = "MILLISECONDS", default_value_t = 1000)]
    pub restart_delay_ms: u64,
    /// Restarts in a row, each within a minute of the last start, before giving up.
    #[arg(long, value_name = "COUNT", default_value_t = 5)]
    pub max_restarts: u32,
    /// Write the supervisor's and the kernel's log to this file, rotated by size.
    #[arg(long, value_name = "FILE")]
    pub log_file: Option<PathBuf>,
    /// Bytes at which the log file is rotated.
    #[arg(long, value_name = "BYTES", default_value_t = LOG_MAX_SIZE)]
    pub log_max_size: u64,
    /// Rotated copies of the log file kept (`<FILE>.1` is the newest).
    #[arg(long, value_name = "COUNT", default_value_t = LOG_KEEP)]
    pub log_keep: u32,
    /// Watch this running kernel instead of starting one: `<pid>[:<fd>]`.
    #[arg(long, value_name = "PID[:FD]", hide = true)]
    pub adopt_kernel: Option<String>,
    /// A kernel finishing its flows after an upgrade, as for `--adopt-kernel`.
    #[arg(long, value_name = "PID[:FD]", hide = true)]
    pub adopt_draining: Vec<String>,
}

/// `rivulet service`.
#[derive(Debug, Args)]
pub struct ServiceArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: ServiceAction,
}

/// `rivulet service <action>`.
#[derive(Debug, Subcommand)]
pub enum ServiceAction {
    /// Install and start the service, upgrading a running one in place; needs root.
    #[command(before_help = examples!(
        "sudo rivulet service install",
        "sudo rivulet service install -c /usr/local/etc/rivulet/config.jsonc",
    ))]
    Install {
        /// Configuration file the service runs; the system one by default.
        #[arg(long, short = 'c', value_name = "FILE")]
        config: Option<PathBuf>,
        /// macOS device settings to install with the configuration.
        #[arg(long, requires = "config", value_name = "FILE")]
        device_settings: Option<PathBuf>,
        /// What `config import --first-profile` downloaded for the configuration (macOS).
        #[arg(long, requires = "config", value_name = "FILE")]
        download: Option<PathBuf>,
        /// What the configuration is called in the list of profiles; one that cannot be used is ignored.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Restart a running service on the new program instead of upgrading in place.
        #[arg(long)]
        restart: bool,
        /// Let the user at the console use the control socket, as the macOS app does.
        #[arg(long)]
        allow_console_user: bool,
    },
    /// Stop and remove the service and revert its system changes; needs root.
    #[command(before_help = examples!("sudo rivulet service uninstall", "sudo rivulet service uninstall --purge"))]
    Uninstall {
        /// Also delete the state and cache directories.
        #[arg(long)]
        purge: bool,
    },
    /// Show whether the service runs, its kernel, restarts and the last failure.
    #[command(before_help = examples!("rivulet service status"))]
    Status,
}

/// Log verbosity.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum LogLevel {
    /// No logs.
    Off,
    /// Failures only.
    Error,
    /// Failures and warnings.
    Warn,
    /// Lifecycle and configuration changes.
    Info,
    /// Also every flow.
    Debug,
    /// Everything.
    Trace,
}

/// `rivulet config apply`.
#[derive(Debug, Args)]
pub struct ApplyArgs {
    /// The file.
    #[command(flatten)]
    pub file: ConfigFile,
    /// What happens to the flows this affects; kept by default.
    #[arg(long, value_enum)]
    pub policy: Option<Policy>,
    /// Generation the change is based on; the one in effect by default.
    #[arg(long, value_name = "GENERATION")]
    pub base: Option<u64>,
}

/// Where a patch comes from: a JSONC array of `upsert`, `remove`, `rename`,
/// `set` and rule operations.
#[derive(Debug, Args)]
#[command(group = clap::ArgGroup::new("source").required(true).args(["file", "inline"]))]
pub struct PatchSource {
    /// Patch file, a list of operations as in the examples; `-` reads standard input.
    #[arg(value_name = "PATCH")]
    pub file: Option<PathBuf>,
    /// The patch itself instead of a file.
    #[arg(long, value_name = "JSON")]
    pub inline: Option<String>,
}

/// `rivulet config edit`.
#[derive(Debug, Args)]
pub struct PatchArgs {
    /// End this temporary modification only if the file is saved, in the same generation.
    #[arg(long, value_name = "ID", conflicts_with_all = ["profile", "dry_run"])]
    pub replace_overlay: Option<u64>,
    /// The patch.
    #[command(flatten)]
    pub source: PatchSource,
    /// Only show what would change, with the file's changed lines.
    #[arg(long)]
    pub dry_run: bool,
    /// Another profile than the one in use; nothing that runs changes.
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,
    /// What happens to the flows this affects; kept by default.
    #[arg(long, value_enum)]
    pub policy: Option<Policy>,
    /// Who makes the change, as the history records it.
    #[arg(long, value_name = "NAME")]
    pub actor: Option<String>,
}

/// `rivulet changes`.
#[derive(Debug, Args)]
pub struct ChangesArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: ChangesAction,
}

/// `rivulet changes <action>`.
#[derive(Debug, Subcommand)]
pub enum ChangesAction {
    /// List what they changed that still holds, or was taken back.
    #[command(before_help = examples!("rivulet changes list"))]
    List,
    /// Put back everything one of them changed; what others changed since stays.
    #[command(before_help = examples!("rivulet changes undo", "rivulet changes undo 3"))]
    Undo {
        /// Identifier, as listed; the last one that can be undone without it.
        id: Option<u64>,
    },
}

/// `rivulet overlays`.
#[derive(Debug, Args)]
pub struct OverlayArgs {
    /// What to do.
    #[command(subcommand)]
    pub action: OverlayAction,
}

/// `rivulet overlays <action>`.
#[derive(Debug, Subcommand)]
pub enum OverlayAction {
    /// List the temporary modifications in effect.
    #[command(before_help = examples!("rivulet overlays list"))]
    List,
    /// Add a temporary modification on top of the configuration file.
    #[command(before_help = examples!(
        "rivulet overlays add --for 1h patch.jsonc",
        "rivulet overlays add --for 30m --inline '[{\"op\":\"insert_rule\",\"section\":\"rules\",\"before\":0,\"value\":{\"domain\":\"example.com\",\"to\":\"direct\"}}]'",
    ))]
    Add(OverlayAddArgs),
    /// Remove a temporary modification.
    #[command(before_help = examples!("rivulet overlays rm 2"))]
    Rm {
        /// Identifier, as listed.
        id: u64,
        /// What happens to the flows this affects; as when it was added by default.
        #[arg(long, value_enum)]
        policy: Option<Policy>,
        /// Who removes it, as the history records it.
        #[arg(long, value_name = "NAME")]
        actor: Option<String>,
    },
}

/// `rivulet overlays add`.
#[derive(Debug, Args)]
pub struct OverlayAddArgs {
    /// The patch.
    #[command(flatten)]
    pub source: PatchSource,
    /// Remove it again after this long, such as 90s, 10m or 1h30m; kept until removed otherwise.
    #[arg(long = "for", value_name = "DURATION", value_parser = parse_duration)]
    pub expires_in: Option<u64>,
    /// A description kept with it.
    #[arg(long, value_name = "TEXT")]
    pub note: Option<String>,
    /// Only show what would change.
    #[arg(long)]
    pub dry_run: bool,
    /// What happens to the flows this affects; kept by default.
    #[arg(long, value_enum)]
    pub policy: Option<Policy>,
    /// Who adds it, as the history records it.
    #[arg(long, value_name = "NAME")]
    pub actor: Option<String>,
}

/// Parses a destination: `host`, `host:port`, or an address copied from a
/// browser, of which it keeps those two.
pub fn parse_target(text: &str) -> Result<String, String> {
    let Some((scheme, rest)) = text.split_once("://") else {
        return Ok(text.to_owned());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    if host.is_empty() {
        return Err("no host in it: give a host such as example.com".to_owned());
    }
    let has_port = host
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    Ok(match scheme {
        "http" | "ws" if !has_port => format!("{host}:80"),
        _ => host.to_owned(),
    })
}

/// A period, the same way for every command that looks back.
#[derive(Clone, Copy, Debug, Args)]
pub struct PeriodArgs {
    /// From then on: this long ago (30m, 24h, 7d) or a local time (21:00, 2026-12-23T21:00).
    #[arg(long, value_name = "WHEN", value_parser = parse_when)]
    pub since: Option<When>,
    /// Up to then, written the same way; now by default.
    #[arg(long, value_name = "WHEN", value_parser = parse_when)]
    pub until: Option<When>,
}

/// A moment as the command line writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// This many milliseconds ago.
    Ago(u64),
    /// A local time; without a date, the latest one that has passed.
    At {
        /// Year, month and day.
        date: Option<(u16, u8, u8)>,
        /// Seconds into the day.
        second: u32,
    },
}

/// Parses `30m`, `21:00`, `2026-12-23` or `2026-12-23 21:00`.
pub fn parse_when(text: &str) -> Result<When, String> {
    let text = text.trim();
    if !text.contains([':', '-']) {
        if let Ok(ago) = parse_duration(text) {
            return Ok(When::Ago(ago));
        }
    } else if let Some(at) = clock(text) {
        return Ok(at);
    }
    Err(format!(
        "invalid time '{text}': use how long ago, such as 30m or 7d, or a local time, such as 21:00 or 2026-12-23T21:00"
    ))
}

fn clock(text: &str) -> Option<When> {
    fn number(text: &str, digits: usize, most: u32) -> Option<u32> {
        let plain = text.len() == digits && text.bytes().all(|b| b.is_ascii_digit());
        text.parse().ok().filter(|n: &u32| plain && *n <= most)
    }
    let (date, time) = match text.split_once([' ', 'T']) {
        Some((date, time)) => (Some(date), Some(time)),
        None if text.contains(':') => (None, Some(text)),
        None => (Some(text), None),
    };
    let date = match date {
        None => None,
        Some(date) => {
            let mut parts = date.split('-');
            let year = number(parts.next()?, 4, 9999)?;
            let month = number(parts.next()?, 2, 12).filter(|m| *m > 0)?;
            let last = match month {
                4 | 6 | 9 | 11 => 30,
                2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
                2 => 28,
                _ => 31,
            };
            let day = number(parts.next()?, 2, last).filter(|d| *d > 0)?;
            if parts.next().is_some() || year < 1970 {
                return None;
            }
            Some((year as u16, month as u8, day as u8))
        }
    };
    let second = match time {
        None => 0,
        Some(time) => {
            let mut parts = time.split(':');
            let hour = number(parts.next()?, 2, 23)?;
            let minute = number(parts.next()?, 2, 59)?;
            let second = parts.next().map_or(Some(0), |s| number(s, 2, 59))?;
            if parts.next().is_some() {
                return None;
            }
            hour * 3600 + minute * 60 + second
        }
    };
    Some(When::At { date, second })
}

/// Parses a duration such as `90s`, `10m` or `1h30m` into milliseconds.
pub fn parse_duration(text: &str) -> Result<u64, String> {
    let bad = || {
        format!(
            "invalid duration '{text}': use a number with ms, s, m, h or d, such as 10m or 1h30m"
        )
    };
    let mut total: u64 = 0;
    let mut rest = text.trim();
    if rest.is_empty() {
        return Err(bad());
    }
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return Err(bad());
        }
        let number: u64 = rest[..digits].parse().map_err(|_| bad())?;
        rest = &rest[digits..];
        let unit = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let scale = match &rest[..unit] {
            "ms" => 1,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            _ => return Err(bad()),
        };
        rest = &rest[unit..];
        total = number
            .checked_mul(scale)
            .and_then(|ms| total.checked_add(ms))
            .ok_or_else(bad)?;
    }
    if total == 0 {
        return Err(format!("invalid duration '{text}': must be positive"));
    }
    Ok(total)
}

/// Connection policy names on the command line.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Policy {
    /// Leave established flows running.
    Preserve,
    /// Close affected flows immediately.
    Disconnect,
    /// Let affected flows finish, closing them after the drain timeout.
    Drain,
}
impl From<Policy> for rivulet_control::types::ConnectionPolicy {
    fn from(p: Policy) -> Self {
        match p {
            Policy::Preserve => Self::Preserve,
            Policy::Disconnect => Self::Disconnect,
            Policy::Drain => Self::Drain,
        }
    }
}

/// `rivulet insight report`.
#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Which period; the last hour by default.
    #[command(flatten)]
    pub period: PeriodArgs,
    /// Keep these as they are too, besides nodes, historical service IDs and apps.
    #[arg(long, value_enum, value_delimiter = ',', value_name = "CATEGORIES")]
    pub keep: Vec<ReportCategory>,
    /// Replace these by codes, such as `--drop apps`.
    #[arg(long, value_enum, value_delimiter = ',', value_name = "CATEGORIES")]
    pub drop: Vec<ReportCategory>,
    /// Write to this file, `-` for standard output (rivulet-report-<local time>.jsonl).
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

/// A category of private values of a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum ReportCategory {
    Addresses,
    Domains,
    Networks,
    Nodes,
    Services,
    Apps,
}

impl From<ReportCategory> for rivulet_control::types::ReportCategory {
    fn from(c: ReportCategory) -> Self {
        match c {
            ReportCategory::Addresses => Self::Addresses,
            ReportCategory::Domains => Self::Domains,
            ReportCategory::Networks => Self::Networks,
            ReportCategory::Nodes => Self::Nodes,
            ReportCategory::Services => Self::Services,
            ReportCategory::Apps => Self::Apps,
        }
    }
}

/// Kinds of origin on the command line.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum OriginKindArg {
    /// An app, or a program the user runs.
    App,
    /// A process of the operating system's own.
    System,
    /// The kernel itself.
    Rivulet,
    /// Another device.
    Device,
    /// The device itself, where no process is named.
    Local,
}
impl From<OriginKindArg> for rivulet_control::types::FlowOriginKind {
    fn from(k: OriginKindArg) -> Self {
        match k {
            OriginKindArg::App => Self::App,
            OriginKindArg::System => Self::System,
            OriginKindArg::Rivulet => Self::Rivulet,
            OriginKindArg::Device => Self::Device,
            OriginKindArg::Local => Self::Local,
        }
    }
}

/// The axes of `rivulet flows count`.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum AxisArg {
    /// Who started the flows.
    Origin,
    /// Where they go.
    Target,
}
impl From<AxisArg> for rivulet_control::types::FlowAxis {
    fn from(a: AxisArg) -> Self {
        match a {
            AxisArg::Origin => Self::Origin,
            AxisArg::Target => Self::Target,
        }
    }
}

/// Transports on the command line.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Transport {
    /// Streams.
    Tcp,
    /// Datagrams.
    Udp,
    /// ICMP echo (ping).
    Icmp,
    /// Another IP protocol (GRE, ESP, ...).
    Ip,
}
impl Transport {
    /// As written on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Icmp => "icmp",
            Self::Ip => "ip",
        }
    }
}
impl From<Transport> for Network {
    fn from(n: Transport) -> Self {
        match n {
            Transport::Tcp => Self::Tcp,
            Transport::Udp => Self::Udp,
            Transport::Icmp => Self::Icmp,
            Transport::Ip => Self::Ip,
        }
    }
}

fn parse_ip_protocol(s: &str) -> Result<u8, String> {
    rivulet_config::rules::ip_protocol(s)
        .ok_or_else(|| format!("unknown IP protocol '{s}': a name such as gre or a number 0-255"))
}

/// `rivulet nodes test`.
#[derive(Debug, Args)]
pub struct TestArgs {
    /// Nodes and endpoints to test; a group stands for its members; every group's by default.
    pub outbounds: Vec<String>,
    /// URL to request instead of the configured latency_test.url.
    #[arg(long, value_name = "URL")]
    pub url: Option<String>,
    /// Deadline of each test instead of latency_test.timeout, such as 3s (at most 1m).
    #[arg(long, value_name = "DURATION", value_parser = parse_duration)]
    pub timeout: Option<u64>,
    /// Also show where the time went: resolving, connecting, the handshake and the request.
    #[arg(short, long)]
    pub verbose: bool,
}

/// DNS query origins on the command line.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum OriginArg {
    /// A client query, as the DNS inbound receives it.
    Hijack,
    /// A routing rule needs the destination's addresses.
    Route,
    /// An outbound needs its server's addresses.
    Outbound,
}
impl From<OriginArg> for DnsOrigin {
    fn from(o: OriginArg) -> Self {
        match o {
            OriginArg::Hijack => Self::Hijack,
            OriginArg::Route => Self::Route,
            OriginArg::Outbound => Self::Outbound,
        }
    }
}

/// `rivulet events`.
#[derive(Debug, Args)]
pub struct EventsArgs {
    /// Only these kinds, comma-separated; traffic and log kinds come only when named.
    #[arg(long = "kind", value_name = "KIND", value_parser = event_kinds(), value_delimiter = ',')]
    pub kinds: Vec<EventKind>,
}

/// Every kind of event there is, spelled as on the wire.
fn event_kinds() -> impl TypedValueParser<Value = EventKind> {
    let values = EventKind::described().iter();
    let values = values.map(|(name, what)| PossibleValue::new(name.as_str()).help(what.as_str()));
    PossibleValuesParser::new(values).try_map(|name| serde_json::from_value(name.into()))
}

#[cfg(test)]
mod tests {
    use super::{When, parse_duration, parse_target, parse_when};
    use clap::FromArgMatches;

    fn parse(args: &[&str]) -> Result<super::Cli, clap::Error> {
        let matches = super::command().try_get_matches_from(args)?;
        super::Cli::from_arg_matches(&matches)
    }

    #[test]
    fn every_kind_of_event_can_be_named() {
        for (name, what) in super::EventKind::described() {
            assert!(!what.is_empty() && !what.contains('\n'), "{name}: {what}");
            assert!(
                parse(&["rivulet", "events", "--kind", name]).is_ok(),
                "{name}"
            );
        }
        assert!(parse(&["rivulet", "events", "--kind", "traffic,nothing"]).is_err());
    }

    /// One in 64 identifiers of devices begins with a hyphen, and what follows
    /// may be anything of base64.
    #[test]
    fn a_devices_identifier_is_no_option() {
        for id in [
            "-x5--KtbHlcvNlnMNuL6Ly8Vbui07MxdpEawfbO_xKE",
            "-hV5wkFHhkHUr_xZlYI-rfSFis1n8Zeb5m02XKtl35I",
            "--5wkFHhkHUr_xZlYI-rfSFis1n8Zeb5m02XKtl35IA",
        ] {
            for args in [
                &["devices", "rename", id, "phone"][..],
                &["devices", "rm", id],
                &["devices", "allow", id],
                &["devices", "allow-manage", id],
                &["devices", "disallow", id],
                &["devices", "allow-follow", id],
                &["devices", "disallow-follow", id],
                &["devices", "profiles", id, "--json"],
                &["follow", "start", id, "work", "--name", "desk", "--select"],
                &["follow", "start", "--name", "desk", id, "work"],
                &["--device", id, "status"],
            ] {
                let args = [&["rivulet"], args].concat();
                let parsed = parse(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
                assert!(format!("{parsed:?}").contains(id), "{parsed:?}");
            }
        }
        let options = parse(&["rivulet", "follow", "start", "desk", "work", "--select"]).unwrap();
        assert!(format!("{options:?}").contains("select: true"));
        // Without one, what stands there is still an option.
        assert!(parse(&["rivulet", "devices", "rm", "--help"]).is_err());
        assert!(parse(&["rivulet", "devices", "allow", "desk", "--for", "1h"]).is_err());
    }

    #[test]
    fn a_moment_is_how_long_ago_or_a_local_time() {
        assert_eq!(parse_when("1h30m"), Ok(When::Ago(5_400_000)));
        let at = |date, second| Ok(When::At { date, second });
        assert_eq!(parse_when("21:05"), at(None, 75_900));
        assert_eq!(parse_when("2026-12-23"), at(Some((2026, 12, 23)), 0));
        for text in ["2028-02-29 21:05:09", "2028-02-29T21:05:09"] {
            assert_eq!(parse_when(text), at(Some((2028, 2, 29)), 75_909));
        }
        for bad in [
            "",
            "yesterday",
            "24:00",
            "21:60",
            "9:5",
            "2026-02-29",
            "2026-13-01",
            "12-23",
            "-1h",
        ] {
            assert!(parse_when(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn durations_combine_units() {
        assert_eq!(parse_duration("500ms"), Ok(500));
        assert_eq!(parse_duration("90s"), Ok(90_000));
        assert_eq!(parse_duration("10m"), Ok(600_000));
        assert_eq!(parse_duration("1h30m"), Ok(5_400_000));
        assert_eq!(parse_duration("2d"), Ok(172_800_000));
        for bad in [
            "",
            "10",
            "m",
            "10x",
            "1.5h",
            "0s",
            "-1m",
            "99999999999999999999d",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_copied_address_stands_for_its_host() {
        for (given, target) in [
            ("example.com", "example.com"),
            ("example.com:53", "example.com:53"),
            ("2001:db8::1", "2001:db8::1"),
            ("https://example.com/a?b=c:9", "example.com"),
            ("http://example.com", "example.com:80"),
            ("https://me:pw@example.com:8443/", "example.com:8443"),
            ("https://[2001:db8::1]/", "[2001:db8::1]"),
        ] {
            assert_eq!(parse_target(given).as_deref(), Ok(target), "{given}");
        }
        assert!(parse_target("https:///x").is_err());
    }

    #[test]
    fn directory_options_go_anywhere() {
        for line in [
            &["rivulet", "--config-dir", "/x", "rules", "list"],
            &["rivulet", "rules", "--config-dir", "/x", "list"],
            &["rivulet", "rules", "list", "--config-dir", "/x"],
        ] {
            let dir = parse(line).unwrap().dirs.config_dir;
            assert_eq!(dir.as_deref(), Some(std::path::Path::new("/x")), "{line:?}");
        }
        assert!(parse(&["rivulet", "status", "--json"]).unwrap().json);
        let cli = parse(&["rivulet", "status", "--socket", "/s"]).unwrap();
        assert_eq!(cli.socket.as_deref(), Some(std::path::Path::new("/s")));
    }

    #[test]
    fn hosts_without_a_port_are_accepted() {
        let cli = parse(&["rivulet", "why", "youtube.com"]).unwrap();
        assert!(
            matches!(cli.command, super::Command::Why(w) if w.target.as_deref() == Some("youtube.com"))
        );
        assert!(parse(&["rivulet", "why", "--flow", "3"]).is_ok());
        assert!(parse(&["rivulet", "why"]).is_err());
    }

    #[test]
    fn a_group_alone_lists_or_tells_its_status() {
        let read = |line: &str| {
            let words = line.split(' ').map(Into::into).collect();
            super::matches(words).map(|m| {
                let mut path = Vec::new();
                let mut m = &m;
                while let Some((name, inner)) = m.subcommand() {
                    path.push(name.to_owned());
                    m = inner;
                }
                path.join(" ")
            })
        };
        assert_eq!(read("rivulet nodes").unwrap(), "nodes list");
        assert_eq!(read("rivulet --json nodes").unwrap(), "nodes list");
        assert_eq!(read("rivulet nodes --json").unwrap(), "nodes list");
        assert_eq!(read("rivulet capture").unwrap(), "capture status");
        // Nothing to look at, or something else is missing.
        for line in [
            "rivulet",
            "rivulet dns",
            "rivulet config",
            "rivulet groups select",
            "rivulet groups nonsense",
            "rivulet nodes --help",
            "rivulet why",
        ] {
            assert!(read(line).is_err(), "{line}");
        }
        // Whatever a group stands for needs nothing more.
        for group in super::command().get_subcommands() {
            let Some(look) = ["list", "status"]
                .into_iter()
                .find(|name| group.find_subcommand(name).is_some())
            else {
                continue;
            };
            let name = group.get_name();
            assert_eq!(
                read(&format!("rivulet {name}")).unwrap(),
                format!("{name} {look}")
            );
        }
    }

    #[test]
    fn insight_report_takes_a_period_categories_and_a_file() {
        let parsed = parse(&[
            "rivulet",
            "insight",
            "report",
            "--since",
            "24h",
            "--until",
            "1h",
            "--keep",
            "domains,networks",
            "--drop",
            "apps",
            "-o",
            "-",
        ])
        .unwrap();
        let super::Command::Insight(super::InsightArgs {
            action: super::InsightAction::Report(args),
        }) = parsed.command
        else {
            panic!("not a report")
        };
        assert_eq!(
            (args.period.since, args.period.until),
            (Some(When::Ago(86_400_000)), Some(When::Ago(3_600_000)))
        );
        assert_eq!(
            args.keep,
            [
                super::ReportCategory::Domains,
                super::ReportCategory::Networks
            ]
        );
        assert_eq!(args.drop, [super::ReportCategory::Apps]);
        assert_eq!(args.output.as_deref(), Some(std::path::Path::new("-")));
        for bad in [&["--keep", "accounts"][..], &["--since", "soon"]] {
            let line: Vec<&str> = ["rivulet", "insight", "report"]
                .into_iter()
                .chain(bad.iter().copied())
                .collect();
            assert!(parse(&line).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn session_filter_needs_both_parts_of_the_recorded_key() {
        let query = |key: &str| parse(&["rivulet", "flows", "closed", "--session", key]);
        let super::Command::Flows(super::FlowsArgs {
            action: super::FlowsAction::Closed { filter, .. },
        }) = query("7@1690611034567").unwrap().command
        else {
            panic!()
        };
        let key = filter.session.unwrap();
        assert_eq!((key.id, key.established_ms), (7, 1690611034567));
        for key in ["7", "7@", "@1", "7@bad", "7@1@2"] {
            assert!(query(key).is_err());
        }
    }

    #[test]
    fn flow_column_sets_add_up() {
        let cli = parse(&["rivulet", "flows", "list", "--timing", "--transfer"]).unwrap();
        let super::Command::Flows(super::FlowsArgs {
            action: super::FlowsAction::List { columns, .. },
        }) = cli.command
        else {
            panic!()
        };
        assert!(columns.timing && columns.transfer);
    }
}

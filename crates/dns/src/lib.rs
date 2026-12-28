//! DNS clients (DoH, DoT, UDP, TCP, system), the hijack server, caching and rule-based server selection.
//!
//! Every query takes one path ([`Dns`]): after checking hosts, DNS rules from `rivulet-route` pick a
//! server or rejection, the shared [`Cache`] answers or merges it, and the
//! server ([`Upstream`]) queries through its own detour. Server groups add
//! concurrent members, answer validation and a fallback. [`graph`] checks the
//! configuration statically, and [`ReverseMap`] turns hijacked and fixed answers into
//! domain candidates for routing.
#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod assemble;
mod cache;
mod client;
mod confirmation;
mod destination;
mod fakeip;
pub mod graph;
mod group;
mod hosts;
mod inbound;
mod iterative;
mod message;
mod names;
mod platform;
mod retention;
mod reverse;
mod router;
mod settings;
mod system;
mod upstream;

/// For how long an address a server gave shows that it does its work, so that
/// a name it turns away meanwhile is one it blocks.
pub const SERVES: std::time::Duration = std::time::Duration::from_secs(60);

pub use assemble::{ServerEntry, build_servers};
pub use cache::{Cache, CacheOptions, CacheStats, CacheStatus, Cached, ExportedAnswer};
pub use client::observe_egress;
pub use confirmation::{CONFIRMATION_KEY, Confirmations};
pub use destination::{Destination, DestinationDecision, DestinationPolicy};
pub use fakeip::{
    DEFAULT_INET4_RANGE, DEFAULT_INET6_RANGE, DEFAULT_TTL, FAKEIP_FILE, FAKEIP_TYPE, FakeIpRanges,
    FakeIpStore,
};
pub use group::{GroupOutcome, GroupReport, MemberReport, MemberResult, OtherwiseReport};
pub use hickory_proto;
pub use hosts::{HostsSource, SystemHosts};
pub use inbound::{
    DnsInbound, DnsInboundFactory, DnsSockets, INBOUND_TYPE, InboundSettings, QueryHandler,
    answer_bytes,
};
pub use message::{Question, addresses, leads_somewhere, turns_away};
pub use platform::{PlatformAnswer, PlatformRecord, PlatformResolver, ResolverUnavailable};
pub use reverse::{ExportedName, ReverseMap, ReverseOptions, ReverseStats};
pub use router::{
    APPLICATION_SIGNAL_NAMES, APPLICATION_SIGNALS_KEY, AddressExplanation, ClientInfo, Dns,
    DnsOptions, Explanation, FlowFacts, HostsLog, Lookup, Outcome, PortalCheck, Query, ResultView,
    Selection, ServerView, Shortcut,
};
pub use settings::{AcceptMode, Bootstrap, CachePolicy, DEFAULT_MAX_STALE, Host};
pub use system::{DomainServers, LinkServer, OsSource, SystemSource, parse_resolv_conf};
pub use upstream::{
    AnswerObserver, AnswerPath, Exchange, Factory, ServerContext, ServerFactory, ServerInfo,
    ServerKind, ServerSpec, Upstream, describe, factories, fakeip_ranges,
};

//! The Discord Provider: a bot posting into the channels of a server the
//! user owns. Each blob is an attachment named by its [`BlobId`]; the
//! channel and message are the blob's [`Locator`], and the blob is found in
//! its message by name.
//!
//! Chunks waiting to post on the same channel at the same moment go up
//! together, as one message of up to 10 attachments and 25 MiB (#287): a
//! channel takes so many messages a second, however small. A Chunk with no
//! post under way before it goes alone at once. Deleting any blob on a
//! message deletes the message, so Zenkumo deletes one only once every
//! blob on it is garbage ([`Provider::shares_locators`]).
//!
//! A Storage Account's channels are the text channels of a category
//! Zenkumo made, or found, in the server (#285): Discord limits posting per
//! channel, so Chunks spread over them. The home channel, the category's
//! oldest, holds the pins and the Catalog Snapshots, and a Locator naming
//! no channel means it. An account from before 1.7 has no category: its
//! one channel is home. Channels being retired (#286) take no new Chunks.
//!
//! Attachment download links are signed and expire. Each link seen, when
//! posting, listing or reading a message, is kept in memory until a minute
//! before its expiry, so reading a blob again costs only the download; a
//! read with no fresh link asks Discord for the message (#284). The two blobs Zenkumo finds without a
//! Locator, the Owner Marker and the Catalog Snapshot index, are pinned and
//! found by listing the pins; a channel holds no other pins of Zenkumo's.
//! Discord does not meter storage, so it reports no free space.
//!
//! Connecting makes no request. Adding the account checks the bot's
//! permissions anyway: writing the Owner Marker reads the pins, posts and
//! pins.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use ureq::Body;
use ureq::http::Response;

use super::{
    BlobId, BlobPage, DiscordCategory, FOUND_BY_ID, ListedBlob, Locator, Provider, ProviderError,
    listed_name,
};

pub(super) const API: &str = "https://discord.com/api/v10";

/// What every blob but a Chunk is named starting with.
const ZENKUMO: &str = "zenkumo-";

/// Rate-limited this many times in a row, a request gives up.
const MAX_RATE_LIMITED: u32 = 5;

/// Requests Discord answered 429, in this process.
static RATE_LIMITED: AtomicU64 = AtomicU64::new(0);
/// Microseconds spent waiting out rate limits, announced or answered, in
/// this process.
static WAITED_MICROS: AtomicU64 = AtomicU64::new(0);
// The 429s by the scope Discord gave, its `X-RateLimit-Scope`.
static SCOPE_USER: AtomicU64 = AtomicU64::new(0);
static SCOPE_SHARED: AtomicU64 = AtomicU64::new(0);
static SCOPE_GLOBAL: AtomicU64 = AtomicU64::new(0);
static SCOPE_UNSTATED: AtomicU64 = AtomicU64::new(0);
/// The longest wait a 429 asked for, in microseconds.
static LONGEST_ASKED_MICROS: AtomicU64 = AtomicU64::new(0);

/// How Discord's rate limits held up every Discord Storage Account in this
/// process so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RateLimits {
    /// Requests Discord answered 429 Too Many Requests.
    pub rate_limited: u64,
    /// Time spent waiting before sending, for a 429 or a spent bucket,
    /// summed over the requests that waited at once.
    pub waited: Duration,
    /// The 429s Discord said were of the bot's own limit on the route
    /// (`X-RateLimit-Scope: user`).
    pub scope_user: u64,
    /// The 429s of a limit shared with others on the resource (`shared`).
    pub scope_shared: u64,
    /// The 429s of the bot's global limit (`global`).
    pub scope_global: u64,
    /// The 429s Discord gave no scope for.
    pub scope_unstated: u64,
    /// The longest wait a 429 asked for.
    pub longest_asked: Duration,
}

/// See [`RateLimits`].
#[must_use]
pub fn rate_limits() -> RateLimits {
    RateLimits {
        rate_limited: RATE_LIMITED.load(Ordering::Relaxed),
        waited: Duration::from_micros(WAITED_MICROS.load(Ordering::Relaxed)),
        scope_user: SCOPE_USER.load(Ordering::Relaxed),
        scope_shared: SCOPE_SHARED.load(Ordering::Relaxed),
        scope_global: SCOPE_GLOBAL.load(Ordering::Relaxed),
        scope_unstated: SCOPE_UNSTATED.load(Ordering::Relaxed),
        longest_asked: Duration::from_micros(LONGEST_ASKED_MICROS.load(Ordering::Relaxed)),
    }
}

/// A rate limit asking for a longer wait than this fails the request
/// instead.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// More than any blob Zenkumo stores.
const MAX_DOWNLOAD: u64 = 32 * 1024 * 1024;

// The routes Zenkumo sends requests on, each rate limited apart.
const POST_MESSAGE: &str = "POST /channels/:id/messages";
const GET_MESSAGE: &str = "GET /channels/:id/messages/:id";
const LIST_MESSAGES: &str = "GET /channels/:id/messages";
const DELETE_MESSAGE: &str = "DELETE /channels/:id/messages/:id";
const PIN: &str = "PUT /channels/:id/messages/pins/:id";
const LIST_PINS: &str = "GET /channels/:id/messages/pins";
const ME: &str = "GET /users/@me";
/// An attachment's download, from Discord's CDN rather than the API.
const DOWNLOAD: &str = "GET cdn";

const GUILD_CHANNELS: &str = "GET /guilds/:id/channels";
const CREATE_CHANNEL: &str = "POST /guilds/:id/channels";
const DELETE_CHANNEL: &str = "DELETE /channels/:id";

/// Pins listed per request; Discord's maximum.
const PINS_PAGE: u32 = 50;
/// The largest pinned blob whose bytes are kept between reads: an Owner
/// Marker is a few lines.
const PINNED_BYTES_KEPT: usize = 4096;

const PERMISSIONS: &str = "it needs to view the channel, send messages, attach files, \
     read message history and pin messages";

/// Discord's channel types.
const TEXT_CHANNEL: u8 = 0;
const CATEGORY: u8 = 4;

// The permissions the bot is allowed on the channels it makes, which
// `@everyone` may not view.
const VIEW_CHANNEL: u64 = 1 << 10;
const SEND_MESSAGES: u64 = 1 << 11;
const ATTACH_FILES: u64 = 1 << 15;
const READ_MESSAGE_HISTORY: u64 = 1 << 16;

/// The category's channels are listed again after this long, so channels
/// added on another Instance or by hand are used.
const RELIST_AFTER: Duration = Duration::from_secs(300);

pub(super) struct DiscordProvider {
    agent: ureq::Agent,
    /// The API's base URL.
    api: String,
    auth: String,
    /// The bot's user ID, once asked for.
    me: OnceLock<String>,
    /// The channel holding the pins.
    home: Arc<Channel>,
    /// The category whose text channels the blobs spread over.
    category: Option<DiscordCategory>,
    /// The category's text channels, home first, as last listed.
    listed: Mutex<Option<Listed>>,
    /// The rate limits of requests on no channel: downloads, the bot, the
    /// server.
    limits: Mutex<Limits>,
    /// The rate limits Discord applies to posting on any of the account's
    /// channels, as learned from its 429s (#297).
    posts: Mutex<Limits>,
    /// Chunks waiting to post, and how many posts are under way.
    queue: Mutex<Queue>,
    /// A post of Chunks ended.
    posted: Condvar,
    /// The signed download links seen and not yet near expiry.
    links: Mutex<Links>,
    /// The bytes of small pinned blobs, by the message that holds them: a
    /// message's attachment never changes, and the pins are still listed
    /// each read, so only the download is saved (#296).
    pinned_bytes: Mutex<HashMap<String, (String, Vec<u8>)>>,
    /// Counts uploads, to take channels in turn when equally busy.
    turn: AtomicUsize,
}

/// Discord's error code for a server with no room for another channel.
const MAX_CHANNELS_REACHED: u64 = 30013;

struct Listed {
    at: Instant,
    channels: Vec<Arc<Channel>>,
}

/// One channel blobs are posted into.
struct Channel {
    id: String,
    /// `.../channels/{id}`.
    url: String,
    /// Discord's rate limits on it, as met so far: Discord limits each
    /// channel apart.
    limits: Mutex<Limits>,
    /// Posts of Chunks on it under way.
    uploading: AtomicUsize,
}

/// Posts of Chunks under way at once on an account, over all its channels.
/// Discord lets a bot post only about one message a second, however many
/// channels it spreads them over (#295, #296): so two keep it busy, and
/// Chunks arriving meanwhile wait and go up together, as many to a message
/// as fit.
const POSTS_AT_ONCE: usize = 2;
/// The most attachments on a message: Discord's limit (error 30015).
const MAX_ATTACHMENTS: usize = 10;
/// The most bytes of attachments on a message: Discord takes requests of
/// up to 25 MiB, and the rest of the request is well under the margin.
const MAX_MESSAGE: usize = 25 * 1024 * 1024 - 64 * 1024;

/// The Chunks waiting to post on an account, each by its ticket.
#[derive(Default)]
struct Queue {
    posting: usize,
    next_ticket: u64,
    waiting: VecDeque<Waiting>,
    /// Where the Chunks posted along with another's went, until their
    /// uploads take it.
    posted: HashMap<u64, Result<Posted, ProviderError>>,
}

/// The channel and message a Chunk was posted in.
type Posted = (Arc<Channel>, String);

struct Waiting {
    ticket: u64,
    id: String,
    data: Vec<u8>,
}

impl Queue {
    /// Takes the waiting Chunks that fit on a message beside `bytes` of
    /// others, oldest first.
    fn take_fitting(&mut self, mut bytes: usize) -> Vec<Waiting> {
        let mut taken = Vec::new();
        while taken.len() + 1 < MAX_ATTACHMENTS
            && self
                .waiting
                .front()
                .is_some_and(|w| bytes + w.data.len() <= MAX_MESSAGE)
        {
            let Some(next) = self.waiting.pop_front() else {
                break;
            };
            bytes += next.data.len();
            taken.push(next);
        }
        taken
    }
}

impl Channel {
    fn new(api: &str, id: &str) -> Channel {
        Channel {
            id: id.to_owned(),
            url: format!("{api}/channels/{id}"),
            limits: Mutex::default(),
            uploading: AtomicUsize::new(0),
        }
    }

    /// What a 403 on it means.
    fn forbidden(&self) -> String {
        format!(
            "the bot may not use Discord channel {}: {PERMISSIONS}",
            self.id
        )
    }
}

/// Counts an upload to a channel while alive.
struct Uploading<'a>(&'a Channel);

impl<'a> Uploading<'a> {
    fn begin(channel: &'a Channel) -> Self {
        channel.uploading.fetch_add(1, Ordering::Relaxed);
        Uploading(channel)
    }
}

impl Drop for Uploading<'_> {
    fn drop(&mut self) {
        self.0.uploading.fetch_sub(1, Ordering::Relaxed);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A link is not used this close to its expiry, so it cannot expire
/// while the download starts.
const LINK_MARGIN: Duration = Duration::from_secs(60);

/// Links are dropped once expired, each time this many more are kept.
const LINKS_PRUNED_EVERY: usize = 1024;

/// The signed download links of the attachments seen, by message.
#[derive(Default)]
struct Links {
    by_message: HashMap<String, Vec<Link>>,
    /// Expired links are dropped when this many messages have links.
    prune_at: usize,
}

struct Link {
    filename: String,
    url: String,
    /// When the link stops being used.
    until: SystemTime,
}

impl Links {
    /// Keeps the links on `message`, replacing those it had.
    fn keep(&mut self, message: &Message) {
        let now = SystemTime::now();
        let links: Vec<Link> = message
            .attachments
            .iter()
            .filter_map(|a| {
                let until = expiry(&a.url)?.checked_sub(LINK_MARGIN)?;
                (until > now).then(|| Link {
                    filename: a.filename.clone(),
                    url: a.url.clone(),
                    until,
                })
            })
            .collect();
        if links.is_empty() {
            self.by_message.remove(&message.id);
            return;
        }
        self.by_message.insert(message.id.clone(), links);
        if self.by_message.len() >= self.prune_at {
            for links in self.by_message.values_mut() {
                links.retain(|l| l.until > now);
            }
            self.by_message.retain(|_, links| !links.is_empty());
            self.prune_at = self.by_message.len() + LINKS_PRUNED_EVERY;
        }
    }

    /// A fresh link to blob `id` on `message`, if one was seen.
    fn get(&self, message: &str, id: &BlobId) -> Option<String> {
        let now = SystemTime::now();
        self.by_message
            .get(message)?
            .iter()
            .find(|l| l.filename == id && l.until > now)
            .map(|l| l.url.clone())
    }

    fn forget(&mut self, message: &str) {
        self.by_message.remove(message);
    }
}

/// When a signed download link expires: its `ex` parameter, in hex Unix
/// seconds.
fn expiry(url: &str) -> Option<SystemTime> {
    let (_, query) = url.split_once('?')?;
    let ex = query.split('&').find_map(|p| p.strip_prefix("ex="))?;
    let seconds = u64::from_str_radix(ex, 16).ok()?;
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

/// Discord's rate limits as one Storage Account has met them. Discord
/// limits each route separately, so a spent bucket holds back only the
/// requests that count against it: a read never waits for uploads to
/// spend their bucket (#280).
///
/// A bucket is per channel too, so each channel keeps its own.
#[derive(Default)]
struct Limits {
    /// The bucket each route was last told it counts against, by its
    /// `X-RateLimit-Bucket`. A route not yet answered counts against a
    /// bucket of its own, named after it.
    buckets: HashMap<&'static str, String>,
    /// Until when each spent bucket holds back its requests. Kept once
    /// passed, so a wait refused as too long still holds.
    until: HashMap<String, Instant>,
    /// Until when a global rate limit holds back every request.
    global: Option<Instant>,
}

impl Limits {
    fn bucket(&self, route: &'static str) -> String {
        self.buckets
            .get(route)
            .cloned()
            .unwrap_or_else(|| route.to_owned())
    }

    /// Until when a request on `route` must wait, if at all.
    fn blocked_until(&self, route: &'static str) -> Option<Instant> {
        let bucket = self.until.get(&self.bucket(route)).copied();
        bucket.max(self.global)
    }

    /// Holds back `route`'s bucket, or every request, until `until`.
    fn block(&mut self, route: &'static str, until: Instant, global: bool) {
        if global {
            self.global = self.global.max(Some(until));
        } else {
            let at = self.until.entry(self.bucket(route)).or_insert(until);
            *at = (*at).max(until);
        }
    }

    /// Learns which bucket `route` counts against.
    fn learn(&mut self, route: &'static str, bucket: Option<String>) {
        if let Some(bucket) = bucket {
            self.buckets.insert(route, bucket);
        }
    }
}

#[derive(Deserialize)]
struct Message {
    id: String,
    #[serde(default, rename = "type")]
    kind: u8,
    #[serde(default)]
    attachments: Vec<Attachment>,
    /// For a pin notice, the message that was pinned.
    #[serde(rename = "message_reference")]
    reference: Option<Reference>,
    #[serde(default)]
    author: Option<Author>,
}

#[derive(Deserialize)]
struct Author {
    id: String,
}

#[derive(Deserialize)]
struct Reference {
    message_id: Option<String>,
}

/// The type of the system message Discord posts when a message is pinned.
const PIN_NOTICE: u8 = 6;

#[derive(Deserialize)]
struct Attachment {
    filename: String,
    url: String,
}

impl Message {
    /// Whether the message carries blob `id`.
    fn holds(&self, id: &BlobId) -> bool {
        self.attachments.iter().any(|a| a.filename == id)
    }

    /// Whether the message is a pin of Zenkumo's that should not be: one
    /// an older Zenkumo pinned, such as a Catalog Snapshot's part.
    fn stale_pin(&self) -> bool {
        self.attachments
            .iter()
            .any(|a| a.filename.starts_with(ZENKUMO) && !FOUND_BY_ID.contains(&a.filename.as_str()))
    }
}

#[derive(Deserialize)]
struct PinsPage {
    items: Vec<Pin>,
    has_more: bool,
}

#[derive(Deserialize)]
struct Pin {
    pinned_at: String,
    message: Message,
}

#[derive(Deserialize)]
struct RateLimited {
    retry_after: f64,
    /// It holds back every request, not one bucket.
    #[serde(default)]
    global: bool,
}

/// Discord's answer to one request.
struct Reply {
    status: u16,
    body: Vec<u8>,
}

/// An error Discord answered with.
#[derive(Deserialize)]
struct Refused {
    #[serde(default)]
    code: u64,
}

/// A server's channel, as listing them gives it.
#[derive(Deserialize)]
struct GuildChannel {
    id: String,
    #[serde(rename = "type")]
    kind: u8,
    #[serde(default)]
    name: String,
    #[serde(default)]
    parent_id: Option<String>,
}

/// Sorts Discord IDs oldest first: they grow with time.
fn oldest_first(ids: &mut [String]) {
    ids.sort_by_key(|id| (id.len(), id.clone()));
}

impl DiscordProvider {
    pub(super) fn connect(
        api: &str,
        token: &str,
        home: &str,
        category: Option<DiscordCategory>,
    ) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(300)))
            .build()
            .into();
        let api = api.trim_end_matches('/').to_owned();
        DiscordProvider {
            agent,
            home: Arc::new(Channel::new(&api, home)),
            api,
            me: OnceLock::new(),
            auth: format!("Bot {token}"),
            category,
            listed: Mutex::default(),
            limits: Mutex::default(),
            posts: Mutex::default(),
            queue: Mutex::default(),
            posted: Condvar::new(),
            links: Mutex::default(),
            pinned_bytes: Mutex::default(),
            turn: AtomicUsize::new(0),
        }
    }

    fn links(&self) -> MutexGuard<'_, Links> {
        lock(&self.links)
    }

    /// Sends a request on `route`, waiting out the rate `limits` it counts
    /// against.
    fn send(
        limits: &[&Mutex<Limits>],
        route: &'static str,
        request: impl Fn() -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Reply, ProviderError> {
        let mut rate_limited = 0;
        loop {
            let blocked_until = limits
                .iter()
                .filter_map(|l| lock(l).blocked_until(route))
                .max();
            if let Some(until) = blocked_until {
                wait(until.saturating_duration_since(Instant::now()))?;
            }
            let mut response = request().map_err(|e| unreachable_discord(&e))?;
            let text = |name: &str| {
                response
                    .headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned)
            };
            let number = |name: &str| text(name).and_then(|v| v.parse::<f64>().ok());
            let retry_after = number("retry-after");
            let global = text("x-ratelimit-global").is_some_and(|g| g == "true");
            let spent = number("x-ratelimit-remaining") == Some(0.0);
            let reset_after = number("x-ratelimit-reset-after");
            let scope = text("x-ratelimit-scope");
            if let Some(own) = limits.first() {
                let mut own = lock(own);
                own.learn(route, text("x-ratelimit-bucket"));
                if spent && let Some(reset_after) = reset_after {
                    own.block(route, Instant::now() + seconds(reset_after), false);
                }
            }
            let status = response.status().as_u16();
            let body = response
                .body_mut()
                .with_config()
                .limit(MAX_DOWNLOAD)
                .read_to_vec()
                .map_err(|e| unreachable_discord(&e))?;
            if status != 429 {
                return Ok(Reply { status, body });
            }
            rate_limited += 1;
            RATE_LIMITED.fetch_add(1, Ordering::Relaxed);
            match scope.as_deref() {
                Some("user") => &SCOPE_USER,
                Some("shared") => &SCOPE_SHARED,
                Some("global") => &SCOPE_GLOBAL,
                _ => &SCOPE_UNSTATED,
            }
            .fetch_add(1, Ordering::Relaxed);
            if rate_limited >= MAX_RATE_LIMITED {
                return Err(ProviderError::Unavailable(
                    "Discord keeps rate limiting Zenkumo; try again later".into(),
                ));
            }
            let said = serde_json::from_slice::<RateLimited>(&body).ok();
            let global = global || said.as_ref().is_some_and(|r| r.global);
            let retry_after = said.map(|r| r.retry_after).or(retry_after).unwrap_or(1.0);
            let micros = u64::try_from(seconds(retry_after).as_micros()).unwrap_or(u64::MAX);
            LONGEST_ASKED_MICROS.fetch_max(micros, Ordering::Relaxed);
            // Each limit it is sent under holds back the route: a 429 can
            // come of a limit wider than the channel's own.
            for l in limits {
                lock(l).block(route, Instant::now() + seconds(retry_after), global);
            }
        }
    }

    /// Sends an authorised request on `channel` and checks it succeeded;
    /// `missing` is what a 404 reports as not found.
    fn api(
        &self,
        channel: &Channel,
        route: &'static str,
        missing: &str,
        request: impl Fn(&str) -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Vec<u8>, ProviderError> {
        let posts = [&channel.limits, &self.posts];
        // Discord limits a bot's posts across channels too.
        let limits = if route == POST_MESSAGE {
            &posts[..]
        } else {
            &posts[..1]
        };
        let reply = Self::send(limits, route, || request(&self.auth))?;
        succeeded(reply, missing, &channel.forbidden())
    }

    /// GETs `url` on `channel` with the `query` pairs encoded.
    fn get(
        &self,
        channel: &Channel,
        route: &'static str,
        missing: &str,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<u8>, ProviderError> {
        self.api(channel, route, missing, |auth| {
            self.agent
                .get(url)
                .header("Authorization", auth)
                .query_pairs(query.iter().copied())
                .call()
        })
    }

    /// Sends an authorised request on no channel; `forbidden` is what a
    /// 403 means.
    fn api_elsewhere(
        &self,
        route: &'static str,
        missing: &str,
        forbidden: &str,
        request: impl Fn(&str) -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Vec<u8>, ProviderError> {
        let reply = Self::send(&[&self.limits], route, || request(&self.auth))?;
        succeeded(reply, missing, forbidden)
    }

    fn json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ProviderError> {
        serde_json::from_slice(bytes)
            .map_err(|e| ProviderError::Unavailable(format!("unexpected answer from Discord: {e}")))
    }

    /// The channels blobs go to: home, then the category's other text
    /// channels, oldest first.
    fn channels(&self) -> Vec<Arc<Channel>> {
        let Some(category) = &self.category else {
            return vec![self.home.clone()];
        };
        let mut listed = lock(&self.listed);
        if let Some(listed) = &*listed
            && listed.at.elapsed() < RELIST_AFTER
        {
            return listed.channels.clone();
        }
        let known = listed.take().map_or_else(Vec::new, |l| l.channels);
        // Not listed, the channels known so far will do until next time.
        let channels: Vec<Arc<Channel>> = match self.category_channels(category) {
            Ok(ids) => ids
                .iter()
                .filter(|id| **id != self.home.id)
                .map(|id| match known.iter().find(|c| c.id == *id) {
                    Some(channel) => channel.clone(),
                    None => Arc::new(Channel::new(&self.api, id)),
                })
                .collect(),
            Err(_) => known.into_iter().filter(|c| c.id != self.home.id).collect(),
        };
        let channels: Vec<_> = std::iter::once(self.home.clone()).chain(channels).collect();
        *listed = Some(Listed {
            at: Instant::now(),
            channels: channels.clone(),
        });
        channels
    }

    /// The channels new Chunks go to: all but those being retired.
    fn active(&self) -> Vec<Arc<Channel>> {
        let mut channels = self.channels();
        if let Some(category) = &self.category {
            channels.retain(|c| !category.leaving.contains(&c.id));
        }
        channels
    }

    /// The text channels in `category`, oldest first.
    fn category_channels(&self, category: &DiscordCategory) -> Result<Vec<String>, ProviderError> {
        let all = self.server_channels(&category.server)?;
        let mut ids: Vec<String> = all
            .into_iter()
            .filter(|c| c.kind == TEXT_CHANNEL && c.parent_id.as_ref() == Some(&category.id))
            .map(|c| c.id)
            .collect();
        oldest_first(&mut ids);
        Ok(ids)
    }

    fn server_channels(&self, server: &str) -> Result<Vec<GuildChannel>, ProviderError> {
        let url = format!("{}/guilds/{server}/channels", self.api);
        Self::json(&self.api_elsewhere(
            GUILD_CHANNELS,
            &format!("Discord server {server}"),
            &format!("the bot may not see the channels of Discord server {server}"),
            |auth| self.agent.get(&url).header("Authorization", auth).call(),
        )?)
    }

    /// Creates a channel in `server` of `kind` named `name`, in `parent`,
    /// that only the bot may see; returns its ID.
    fn create_channel(
        &self,
        server: &str,
        kind: u8,
        name: &str,
        parent: Option<&str>,
    ) -> Result<String, ProviderError> {
        let me = self.me()?.to_owned();
        let allowed = VIEW_CHANNEL | SEND_MESSAGES | ATTACH_FILES | READ_MESSAGE_HISTORY;
        let mut body = serde_json::json!({
            "name": name,
            "type": kind,
            // `@everyone` has the server's ID.
            "permission_overwrites": [
                { "id": server, "type": 0, "allow": "0", "deny": VIEW_CHANNEL.to_string() },
                { "id": me, "type": 1, "allow": allowed.to_string(), "deny": "0" },
            ],
        });
        if let Some(parent) = parent {
            body["parent_id"] = parent.into();
        }
        let body = body.to_string();
        let url = format!("{}/guilds/{server}/channels", self.api);
        let reply = Self::send(&[&self.limits], CREATE_CHANNEL, || {
            self.agent
                .post(&url)
                .header("Authorization", &self.auth)
                .content_type("application/json")
                .send(body.as_bytes())
        })?;
        if reply.status == 400
            && Self::json::<Refused>(&reply.body).is_ok_and(|r| r.code == MAX_CHANNELS_REACHED)
        {
            return Err(ProviderError::Unavailable(format!(
                "Discord server {server} has no room for another channel: \
                 a server holds at most {} (error 30013)",
                super::DISCORD_MAX_CHANNELS
            )));
        }
        let reply = succeeded(
            reply,
            &format!("Discord server {server}"),
            &format!(
                "the bot may not make channels in Discord server {server}: \
                 it needs Manage Channels, and to view channels, send messages, \
                 attach files, read message history and pin messages"
            ),
        )?;
        Ok(Self::json::<GuildChannel>(&reply)?.id)
    }

    /// The channel with ID `id`.
    fn channel(&self, id: &str) -> Arc<Channel> {
        if id == self.home.id {
            return self.home.clone();
        }
        self.channels()
            .into_iter()
            .find(|c| c.id == id)
            // A channel no longer in the category still holds its blobs.
            .unwrap_or_else(|| Arc::new(Channel::new(&self.api, id)))
    }

    /// Where message `message` on `channel` is: its message ID alone on
    /// the home channel, as before 1.7.
    fn locator(&self, channel: &Channel, message: String) -> Locator {
        if channel.id == self.home.id {
            Locator(message)
        } else {
            Locator(format!("{}/{message}", channel.id))
        }
    }

    /// The channel and message `at` names.
    fn located(&self, at: &Locator) -> (Arc<Channel>, String) {
        match at.0.split_once('/') {
            Some((channel, message)) => (self.channel(channel), message.to_owned()),
            None => (self.home.clone(), at.0.clone()),
        }
    }

    /// Posts `data` as a message's attachment named `id` on `channel`;
    /// returns the message ID.
    fn post(&self, channel: &Channel, id: &BlobId, data: &[u8]) -> Result<String, ProviderError> {
        self.post_files(channel, &[(id, data)])
    }

    /// Posts `files` as a message's attachments, each named by its blob
    /// ID, on `channel`; returns the message ID.
    fn post_files(
        &self,
        channel: &Channel,
        files: &[(&BlobId, &[u8])],
    ) -> Result<String, ProviderError> {
        let (content_type, body) = multipart(files)?;
        let id = files.first().map_or("", |f| f.0);
        let url = format!("{}/messages", channel.url);
        let reply = self.api(channel, POST_MESSAGE, id, |auth| {
            self.agent
                .post(&url)
                .header("Authorization", auth)
                .content_type(&content_type)
                .send(&body[..])
        })?;
        let message = Self::json::<Message>(&reply)?;
        self.links().keep(&message);
        Ok(message.id)
    }

    fn pin(&self, message: &str) -> Result<(), ProviderError> {
        let home = &self.home;
        let url = format!("{}/messages/pins/{message}", home.url);
        self.api(home, PIN, message, |auth| {
            self.agent
                .put(&url)
                .header("Authorization", auth)
                .send_empty()
        })?;
        // Only clutter if left, so failing to clear it is no failure.
        let _ = self.delete_pin_notice(message);
        Ok(())
    }

    /// Deletes the notice Discord posts in the home channel that `message`
    /// was pinned, so the channel does not fill with them.
    fn delete_pin_notice(&self, message: &str) -> Result<(), ProviderError> {
        let home = &self.home;
        let url = format!("{}/messages", home.url);
        let after: Vec<Message> = Self::json(&self.get(
            home,
            LIST_MESSAGES,
            message,
            &url,
            &[("after", message), ("limit", "50")],
        )?)?;
        for notice in after.iter().filter(|m| {
            m.kind == PIN_NOTICE
                && m.reference.as_ref().and_then(|r| r.message_id.as_deref()) == Some(message)
        }) {
            self.delete_message(home, &notice.id)?;
        }
        Ok(())
    }

    /// Deleting a message that is already gone succeeds.
    fn delete_message(&self, channel: &Channel, message: &str) -> Result<(), ProviderError> {
        let url = format!("{}/messages/{message}", channel.url);
        match self.api(channel, DELETE_MESSAGE, message, |auth| {
            self.agent.delete(&url).header("Authorization", auth).call()
        }) {
            Ok(_) | Err(ProviderError::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }?;
        self.links().forget(message);
        Ok(())
    }

    /// The messages on the home channel holding pinned blob `id`, oldest
    /// first. Listed afresh every time: another Zenkumo Instance may have
    /// replaced them.
    fn pinned(&self, id: &BlobId) -> Result<Vec<String>, ProviderError> {
        Ok(self.pins(id)?.0)
    }

    /// The messages holding pinned blob `id`, oldest first, and the
    /// [stale pins](Message::stale_pin).
    fn pins(&self, id: &BlobId) -> Result<(Vec<String>, Vec<String>), ProviderError> {
        let home = &self.home;
        let mut found = Vec::new();
        let mut stale = Vec::new();
        let url = format!("{}/messages/pins", home.url);
        let limit = PINS_PAGE.to_string();
        let mut before: Option<String> = None;
        loop {
            let mut query = vec![("limit", limit.as_str())];
            if let Some(before) = &before {
                query.push(("before", before));
            }
            let page: PinsPage = Self::json(&self.get(home, LIST_PINS, id, &url, &query)?)?;
            for pin in &page.items {
                self.links().keep(&pin.message);
                if pin.message.holds(id) {
                    found.push(pin.message.id.clone());
                } else if pin.message.stale_pin() {
                    stale.push(pin.message.id.clone());
                }
            }
            before = page.items.last().map(|p| p.pinned_at.clone());
            if !page.has_more || before.is_none() {
                break;
            }
        }
        oldest_first(&mut found);
        Ok((found, stale))
    }

    /// The messages among each channel's newest that hold blob `id`: where
    /// a blob is whose upload was never recorded.
    fn recent(&self, id: &BlobId) -> Result<Vec<(Arc<Channel>, String)>, ProviderError> {
        let mut found = Vec::new();
        for channel in self.channels() {
            let url = format!("{}/messages", channel.url);
            let messages: Vec<Message> =
                Self::json(&self.get(&channel, LIST_MESSAGES, id, &url, &[("limit", "100")])?)?;
            self.keep_links(&messages);
            found.extend(
                messages
                    .into_iter()
                    .filter(|m| m.holds(id))
                    .map(|m| (channel.clone(), m.id)),
            );
        }
        Ok(found)
    }

    fn keep_links(&self, messages: &[Message]) {
        let mut links = self.links();
        for message in messages {
            links.keep(message);
        }
    }

    /// Downloads blob `id` from `message`, by a kept link if one works.
    fn download_blob(
        &self,
        id: &BlobId,
        channel: &Channel,
        message: &str,
    ) -> Result<Vec<u8>, ProviderError> {
        let kept = self.links().get(message, id);
        if let Some(link) = kept {
            let reply = self.download(&link)?;
            // A link refused may have gone stale early: ask for a new one.
            if !matches!(reply.status, 403 | 404) {
                return succeeded(reply, id, &channel.forbidden());
            }
            self.links().forget(message);
        }
        let url = format!("{}/messages/{message}", channel.url);
        let message: Message = Self::json(&self.get(channel, GET_MESSAGE, id, &url, &[])?)?;
        self.links().keep(&message);
        let Some(attachment) = message.attachments.into_iter().find(|a| a.filename == id) else {
            return Err(ProviderError::NotFound(id.to_owned()));
        };
        let reply = self.download(&attachment.url)?;
        succeeded(reply, id, &channel.forbidden())
    }

    /// Downloads by a signed `link`, which takes no token.
    fn download(&self, link: &str) -> Result<Reply, ProviderError> {
        Self::send(&[&self.limits], DOWNLOAD, || self.agent.get(link).call())
    }

    /// The bot's user ID.
    fn me(&self) -> Result<&str, ProviderError> {
        if let Some(me) = self.me.get() {
            return Ok(me);
        }
        let url = format!("{}/users/@me", self.api);
        let me: Author = Self::json(&self.api_elsewhere(
            ME,
            "the bot",
            "Discord rejected the bot token",
            |auth| self.agent.get(&url).header("Authorization", auth).call(),
        )?)?;
        Ok(self.me.get_or_init(|| me.id))
    }

    /// The messages holding blob `id`, oldest last.
    fn messages_holding(
        &self,
        id: &BlobId,
        at: Option<&Locator>,
    ) -> Result<Vec<(Arc<Channel>, String)>, ProviderError> {
        if FOUND_BY_ID.contains(&id) {
            let home = &self.home;
            return Ok(self
                .pinned(id)?
                .into_iter()
                .map(|m| (home.clone(), m))
                .collect());
        }
        if let Some(at) = at {
            return Ok(vec![self.located(at)]);
        }
        let mut found = self.recent(id)?;
        found.sort_by_key(|(_, m)| (m.len(), m.clone()));
        Ok(found)
    }

    /// Posts Chunk `id`: at once, along with any Chunks waiting, if fewer
    /// than [`POSTS_AT_ONCE`] posts are under way; otherwise it waits, to
    /// go up with the next post. Returns where it went.
    fn post_chunk(&self, id: &BlobId, data: &[u8]) -> Result<Posted, ProviderError> {
        let mut queue = lock(&self.queue);
        if queue.posting < POSTS_AT_ONCE {
            queue.posting += 1;
            drop(queue);
            return self.post_together((id, data));
        }
        let ticket = queue.next_ticket;
        queue.next_ticket += 1;
        queue.waiting.push_back(Waiting {
            ticket,
            id: id.to_owned(),
            data: data.to_vec(),
        });
        loop {
            queue = self
                .posted
                .wait(queue)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(posted) = queue.posted.remove(&ticket) {
                return posted;
            }
            if queue.posting < POSTS_AT_ONCE
                && let Some(at) = queue.waiting.iter().position(|w| w.ticket == ticket)
            {
                let mine = queue.waiting.remove(at).expect("found");
                queue.posting += 1;
                drop(queue);
                return self.post_together((id, &mine.data));
            }
        }
    }

    /// Posts `first`, with the Chunks waiting that fit beside it, as one
    /// message on the quietest channel; ends the post, and tells the others
    /// where they went. A rate limit on posting is waited out first, so
    /// the Chunks arriving meanwhile go up too.
    fn post_together(&self, first: (&BlobId, &[u8])) -> Result<Posted, ProviderError> {
        let held = lock(&self.posts).blocked_until(POST_MESSAGE);
        let waited = held.map_or(Ok(()), |until| {
            wait(until.saturating_duration_since(Instant::now()))
        });
        let others = lock(&self.queue).take_fitting(first.1.len());
        let posted = waited.and_then(|()| {
            let channel = self.quietest();
            let _uploading = Uploading::begin(&channel);
            let mut files = vec![first];
            files.extend(others.iter().map(|w| (w.id.as_str(), &w.data[..])));
            let message = self.post_files(&channel, &files)?;
            Ok((channel.clone(), message))
        });
        let mut queue = lock(&self.queue);
        queue.posting -= 1;
        for other in others {
            let theirs = match &posted {
                Ok(posted) => Ok(posted.clone()),
                Err(e) => Err(e.again()),
            };
            queue.posted.insert(other.ticket, theirs);
        }
        drop(queue);
        self.posted.notify_all();
        posted
    }

    /// The channel to post a Chunk on: the one with fewest uploads under
    /// way, taking equals in turn.
    fn quietest(&self) -> Arc<Channel> {
        let mut channels = self.active();
        if channels.is_empty() {
            return self.home.clone();
        }
        // Equally busy channels are taken in turn, so each one's rate limit
        // is spent evenly.
        let turn = self.turn.fetch_add(1, Ordering::Relaxed) % channels.len();
        channels.rotate_left(turn);
        channels
            .into_iter()
            .min_by_key(|c| c.uploading.load(Ordering::Relaxed))
            .unwrap_or_else(|| self.home.clone())
    }

    /// Lists a page of the bot's messages on `channel` before `before`.
    fn list_page(
        &self,
        channel: &Channel,
        before: Option<&str>,
    ) -> Result<(Vec<ListedBlob>, Option<String>), ProviderError> {
        const PAGE: usize = 100;
        let me = self.me()?.to_owned();
        let url = format!("{}/messages", channel.url);
        let limit = PAGE.to_string();
        let mut query = vec![("limit", limit.as_str())];
        if let Some(before) = before {
            query.push(("before", before));
        }
        let messages: Vec<Message> =
            Self::json(&self.get(channel, LIST_MESSAGES, "the channel", &url, &query)?)?;
        self.keep_links(&messages);
        let next = (messages.len() == PAGE)
            .then(|| messages.last().map(|m| m.id.clone()))
            .flatten();
        let blobs = messages
            .into_iter()
            .filter(|m| m.author.as_ref().is_some_and(|a| a.id == me))
            .flat_map(|m| {
                let at = self.locator(channel, m.id);
                m.attachments
                    .into_iter()
                    .filter(|a| listed_name(&a.filename))
                    .map(move |a| ListedBlob {
                        id: a.filename,
                        at: Some(at.clone()),
                    })
            })
            .collect();
        Ok((blobs, next))
    }
}

/// Finds the category named `name` in Discord server `server`, or creates
/// it with `create` channels if given; returns its home channel, its
/// oldest text channel, and its ID.
pub(super) fn settle_category(
    api: &str,
    token: &str,
    server: &str,
    name: &str,
    create: Option<u32>,
) -> Result<(String, String), ProviderError> {
    if name.is_empty() {
        return Err(ProviderError::Unavailable(
            "a Discord Storage Account is found by its home channel".into(),
        ));
    }
    let discord = DiscordProvider::connect(api, token, "", None);
    let all = discord.server_channels(server)?;
    let category = all
        .iter()
        .filter(|c| c.kind == CATEGORY && c.name == name)
        .map(|c| c.id.clone())
        .min_by_key(|id| (id.len(), id.clone()));
    let category = match (category, create) {
        (Some(category), _) => category,
        (None, Some(_)) => discord.create_channel(server, CATEGORY, name, None)?,
        (None, None) => {
            return Err(ProviderError::NotFound(format!(
                "no category named {name} in Discord server {server}"
            )));
        }
    };
    let category = DiscordCategory {
        server: server.to_owned(),
        id: category,
        leaving: Vec::new(),
    };
    let mut channels = discord.category_channels(&category)?;
    if channels.is_empty() {
        let Some(n) = create else {
            return Err(ProviderError::NotFound(format!(
                "no channels in category {name} of Discord server {server}"
            )));
        };
        for i in 1..=n.max(1) {
            let name = format!("zenkumo-{i}");
            channels.push(discord.create_channel(
                server,
                TEXT_CHANNEL,
                &name,
                Some(&category.id),
            )?);
        }
    }
    Ok((channels.swap_remove(0), category.id))
}

/// Puts `channels` channels of `category` in use, `home` among them:
/// channels being retired are taken back first, oldest first, then new
/// ones made; or the newest in use but home are marked leaving. Returns
/// the channels leaving.
pub(super) fn resize(
    api: &str,
    token: &str,
    home: &str,
    category: &DiscordCategory,
    channels: u32,
) -> Result<Vec<String>, ProviderError> {
    let discord = DiscordProvider::connect(api, token, home, Some(category.clone()));
    let all = discord.server_channels(&category.server)?;
    let mut ids = discord.category_channels(category)?;
    ids.retain(|id| id != home);
    let mut leaving: Vec<String> = category
        .leaving
        .iter()
        .filter(|l| ids.contains(l))
        .cloned()
        .collect();
    oldest_first(&mut leaving);
    // Home, then the others in use, oldest first.
    let mut in_use: Vec<String> = std::iter::once(home.to_owned())
        .chain(ids.into_iter().filter(|id| !leaving.contains(id)))
        .collect();
    let wanted = channels.max(1) as usize;
    while in_use.len() < wanted && !leaving.is_empty() {
        in_use.push(leaving.remove(0));
    }
    let mut next = all
        .iter()
        .filter_map(|c| c.name.strip_prefix(ZENKUMO)?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    while in_use.len() < wanted {
        next += 1;
        in_use.push(discord.create_channel(
            &category.server,
            TEXT_CHANNEL,
            &format!("{ZENKUMO}{next}"),
            Some(&category.id),
        )?);
    }
    oldest_first(&mut in_use[1..]);
    leaving.extend(in_use.drain(wanted..));
    oldest_first(&mut leaving);
    Ok(leaving)
}

/// Deletes the channels `ids`, with every message on them. One already
/// gone is no failure.
pub(super) fn delete_channels(api: &str, token: &str, ids: &[String]) -> Result<(), ProviderError> {
    let discord = DiscordProvider::connect(api, token, "", None);
    for id in ids {
        let url = format!("{}/channels/{id}", discord.api);
        let deleted = discord.api_elsewhere(
            DELETE_CHANNEL,
            &format!("channel {id}"),
            &format!("the bot may not delete channel {id}: it needs Manage Channels"),
            |auth| {
                discord
                    .agent
                    .delete(&url)
                    .header("Authorization", auth)
                    .call()
            },
        );
        match deleted {
            Ok(_) | Err(ProviderError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn succeeded(reply: Reply, missing: &str, forbidden: &str) -> Result<Vec<u8>, ProviderError> {
    Err(match reply.status {
        200..=299 => return Ok(reply.body),
        404 => ProviderError::NotFound(missing.to_owned()),
        401 => ProviderError::Unavailable("Discord rejected the bot token".into()),
        403 => ProviderError::Unavailable(forbidden.to_owned()),
        413 => ProviderError::Unavailable(format!("blob {missing} is over Discord's upload limit")),
        status => ProviderError::Unavailable(format!(
            "Discord answered {status}: {}",
            String::from_utf8_lossy(&reply.body)
        )),
    })
}

impl Provider for DiscordProvider {
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<Option<Locator>, ProviderError> {
        if !id.starts_with(ZENKUMO) {
            let (channel, message) = self.post_chunk(id, data)?;
            return Ok(Some(self.locator(&channel, message)));
        }
        let home = &self.home;
        // Catalog Snapshot parts stay home, which is never retired.
        if !FOUND_BY_ID.contains(&id) {
            return Ok(Some(Locator(self.post(home, id, data)?)));
        }
        // Pinned before the old copy goes, so a failure leaves one in place.
        let (old, stale) = self.pins(id)?;
        let message = self.post(home, id, data)?;
        if let Err(e) = self.pin(&message) {
            let _ = self.delete_message(home, &message);
            return Err(e);
        }
        // The newest pinned copy is the one read, so a stale copy that will
        // not delete is left to delete next time.
        for stale in old.into_iter().chain(stale) {
            let _ = self.delete_message(home, &stale);
        }
        Ok(Some(Locator(message)))
    }

    fn get_blob(&self, id: &BlobId, at: Option<&Locator>) -> Result<Vec<u8>, ProviderError> {
        let Some((channel, message)) = self.messages_holding(id, at)?.pop() else {
            return Err(ProviderError::NotFound(id.to_owned()));
        };
        let pinned = FOUND_BY_ID.contains(&id);
        if pinned {
            let cached = self
                .pinned_bytes
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some((held_by, bytes)) = cached.get(id)
                && *held_by == message
            {
                return Ok(bytes.clone());
            }
        }
        let bytes = self.download_blob(id, &channel, &message)?;
        if pinned && bytes.len() <= PINNED_BYTES_KEPT {
            self.pinned_bytes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id.to_owned(), (message, bytes.clone()));
        }
        Ok(bytes)
    }

    fn delete_blob(&self, id: &BlobId, at: Option<&Locator>) -> Result<(), ProviderError> {
        for (channel, message) in self.messages_holding(id, at)? {
            self.delete_message(&channel, &message)?;
        }
        Ok(())
    }

    fn free_space(&self) -> Result<Option<u64>, ProviderError> {
        Ok(None)
    }

    /// A message's worth for each post under way, and another waiting to
    /// go up next.
    fn uploads_at_once(&self) -> usize {
        (POSTS_AT_ONCE + 1) * MAX_ATTACHMENTS
    }

    fn shares_locators(&self) -> bool {
        true
    }

    fn channel_count(&self) -> Option<u32> {
        self.category
            .as_ref()
            .map(|_| u32::try_from(self.active().len()).unwrap_or(u32::MAX))
    }

    /// The bot's own messages, channel by channel, home first, each newest
    /// first and a hundred at a time, Discord's most. `next` is the
    /// channel and the oldest message read, or the next channel alone; a
    /// message ID alone means the home channel.
    fn list_blobs(&self, from: Option<&str>) -> Result<BlobPage, ProviderError> {
        let (channel, before) = match from {
            None => (self.home.clone(), None),
            Some(from) => match from.split_once('/') {
                Some((channel, "")) => (self.channel(channel), None),
                Some((channel, before)) => (self.channel(channel), Some(before)),
                None => (self.home.clone(), Some(from)),
            },
        };
        let (blobs, next) = self.list_page(&channel, before)?;
        let next = if let Some(before) = next {
            Some(format!("{}/{before}", channel.id))
        } else {
            let channels = self.channels();
            let at = channels.iter().position(|c| c.id == channel.id);
            at.and_then(|at| channels.get(at + 1))
                .map(|c| format!("{}/", c.id))
        };
        Ok(BlobPage { blobs, next })
    }
}

fn seconds(s: f64) -> Duration {
    Duration::try_from_secs_f64(s.max(0.0)).unwrap_or(Duration::MAX)
}

fn wait(how_long: Duration) -> Result<(), ProviderError> {
    if how_long > MAX_WAIT {
        return Err(ProviderError::Unavailable(format!(
            "Discord asks Zenkumo to wait {}s; try again later",
            how_long.as_secs()
        )));
    }
    if !how_long.is_zero() {
        let micros = u64::try_from(how_long.as_micros()).unwrap_or(u64::MAX);
        WAITED_MICROS.fetch_add(micros, Ordering::Relaxed);
    }
    std::thread::sleep(how_long);
    Ok(())
}

fn unreachable_discord(e: &ureq::Error) -> ProviderError {
    ProviderError::Unavailable(format!("cannot reach Discord: {e}"))
}

/// A `multipart/form-data` body posting `files` as attachments, each
/// named by its blob ID.
fn multipart(files: &[(&BlobId, &[u8])]) -> Result<(String, Vec<u8>), ProviderError> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|e| ProviderError::Io(std::io::Error::other(e)))?;
    let boundary = format!("zenkumo-{}", hex::encode(random));
    let attachments: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(n, (id, _))| serde_json::json!({ "id": n, "filename": id }))
        .collect();
    let payload = serde_json::json!({ "attachments": attachments });
    let size: usize = files.iter().map(|f| f.1.len() + 256).sum();
    let mut body = Vec::with_capacity(size + 512);
    body.extend(
        format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"payload_json\"\r\n\
             Content-Type: application/json\r\n\r\n\
             {payload}\r\n"
        )
        .as_bytes(),
    );
    for (n, (id, data)) in files.iter().enumerate() {
        body.extend(
            format!(
                "--{boundary}\r\n\
                 Content-Disposition: form-data; name=\"files[{n}]\"; filename=\"{id}\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend(*data);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

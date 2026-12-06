//! The Discord Provider: a bot posting into one channel of a server the user
//! owns. Each blob is the single attachment on its own message, named by its
//! [`BlobId`]; the message ID is the blob's [`Locator`].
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

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use ureq::Body;
use ureq::http::Response;

use super::{
    BlobId, BlobPage, FOUND_BY_ID, ListedBlob, Locator, Provider, ProviderError, listed_name,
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

/// How Discord's rate limits held up every Discord Storage Account in this
/// process so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RateLimits {
    /// Requests Discord answered 429 Too Many Requests.
    pub rate_limited: u64,
    /// Time spent waiting before sending, for a 429 or a spent bucket.
    pub waited: Duration,
}

/// See [`RateLimits`].
#[must_use]
pub fn rate_limits() -> RateLimits {
    RateLimits {
        rate_limited: RATE_LIMITED.load(Ordering::Relaxed),
        waited: Duration::from_micros(WAITED_MICROS.load(Ordering::Relaxed)),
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

/// Pins listed per request; Discord's maximum.
const PINS_PAGE: u32 = 50;

const PERMISSIONS: &str = "it needs to view the channel, send messages, attach files, \
     read message history and pin messages";

pub(super) struct DiscordProvider {
    agent: ureq::Agent,
    /// `.../channels/{id}`.
    channel_url: String,
    channel: String,
    auth: String,
    /// `.../users/@me`: the bot.
    me_url: String,
    /// The bot's user ID, once asked for.
    me: OnceLock<String>,
    /// Discord's rate limits, as met so far.
    limits: Mutex<Limits>,
    /// The signed download links seen and not yet near expiry.
    links: Mutex<Links>,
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
/// A bucket is per channel too, and an account has one channel, so its
/// name alone tells buckets apart.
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

impl DiscordProvider {
    pub(super) fn connect(api: &str, token: &str, channel: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(300)))
            .build()
            .into();
        DiscordProvider {
            agent,
            channel_url: format!("{}/channels/{channel}", api.trim_end_matches('/')),
            me_url: format!("{}/users/@me", api.trim_end_matches('/')),
            me: OnceLock::new(),
            channel: channel.to_owned(),
            auth: format!("Bot {token}"),
            limits: Mutex::default(),
            links: Mutex::default(),
        }
    }

    fn links(&self) -> MutexGuard<'_, Links> {
        self.links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn limits(&self) -> MutexGuard<'_, Limits> {
        self.limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sends a request on `route`, waiting out the rate limits it counts
    /// against.
    fn send(
        &self,
        route: &'static str,
        request: impl Fn() -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Reply, ProviderError> {
        let mut rate_limited = 0;
        loop {
            let blocked_until = self.limits().blocked_until(route);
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
            {
                let mut limits = self.limits();
                limits.learn(route, text("x-ratelimit-bucket"));
                if spent && let Some(reset_after) = reset_after {
                    limits.block(route, Instant::now() + seconds(reset_after), false);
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
            if rate_limited >= MAX_RATE_LIMITED {
                return Err(ProviderError::Unavailable(
                    "Discord keeps rate limiting Zenkumo; try again later".into(),
                ));
            }
            let said = serde_json::from_slice::<RateLimited>(&body).ok();
            let global = global || said.as_ref().is_some_and(|r| r.global);
            let retry_after = said.map(|r| r.retry_after).or(retry_after).unwrap_or(1.0);
            self.limits()
                .block(route, Instant::now() + seconds(retry_after), global);
        }
    }

    /// Sends an authorised request to the API and checks it succeeded;
    /// `missing` is what a 404 reports as not found.
    fn api(
        &self,
        route: &'static str,
        missing: &str,
        request: impl Fn(&str) -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Vec<u8>, ProviderError> {
        let reply = self.send(route, || request(&self.auth))?;
        self.succeeded(reply, missing)
    }

    /// GETs `url` from the API with the `query` pairs encoded.
    fn get(
        &self,
        route: &'static str,
        missing: &str,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<u8>, ProviderError> {
        self.api(route, missing, |auth| {
            self.agent
                .get(url)
                .header("Authorization", auth)
                .query_pairs(query.iter().copied())
                .call()
        })
    }

    fn succeeded(&self, reply: Reply, missing: &str) -> Result<Vec<u8>, ProviderError> {
        let channel = &self.channel;
        Err(match reply.status {
            200..=299 => return Ok(reply.body),
            404 => ProviderError::NotFound(missing.to_owned()),
            401 => ProviderError::Unavailable("Discord rejected the bot token".into()),
            403 => ProviderError::Unavailable(format!(
                "the bot may not use Discord channel {channel}: {PERMISSIONS}"
            )),
            413 => {
                ProviderError::Unavailable(format!("blob {missing} is over Discord's upload limit"))
            }
            status => ProviderError::Unavailable(format!(
                "Discord answered {status}: {}",
                String::from_utf8_lossy(&reply.body)
            )),
        })
    }

    fn json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ProviderError> {
        serde_json::from_slice(bytes)
            .map_err(|e| ProviderError::Unavailable(format!("unexpected answer from Discord: {e}")))
    }

    /// Posts `data` as a message's attachment named `id`; returns the
    /// message ID.
    fn post(&self, id: &BlobId, data: &[u8]) -> Result<String, ProviderError> {
        let (content_type, body) = multipart(id, data)?;
        let url = format!("{}/messages", self.channel_url);
        let reply = self.api(POST_MESSAGE, id, |auth| {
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
        let url = format!("{}/messages/pins/{message}", self.channel_url);
        self.api(PIN, message, |auth| {
            self.agent
                .put(&url)
                .header("Authorization", auth)
                .send_empty()
        })?;
        // Only clutter if left, so failing to clear it is no failure.
        let _ = self.delete_pin_notice(message);
        Ok(())
    }

    /// Deletes the notice Discord posts in the channel that `message` was
    /// pinned, so the channel does not fill with them.
    fn delete_pin_notice(&self, message: &str) -> Result<(), ProviderError> {
        let url = format!("{}/messages", self.channel_url);
        let after: Vec<Message> = Self::json(&self.get(
            LIST_MESSAGES,
            message,
            &url,
            &[("after", message), ("limit", "50")],
        )?)?;
        for notice in after.iter().filter(|m| {
            m.kind == PIN_NOTICE
                && m.reference.as_ref().and_then(|r| r.message_id.as_deref()) == Some(message)
        }) {
            self.delete_message(&notice.id)?;
        }
        Ok(())
    }

    /// Deleting a message that is already gone succeeds.
    fn delete_message(&self, message: &str) -> Result<(), ProviderError> {
        let url = format!("{}/messages/{message}", self.channel_url);
        match self.api(DELETE_MESSAGE, message, |auth| {
            self.agent.delete(&url).header("Authorization", auth).call()
        }) {
            Ok(_) | Err(ProviderError::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }?;
        self.links().forget(message);
        Ok(())
    }

    /// The messages holding pinned blob `id`, oldest first. Listed afresh
    /// every time: another Zenkumo Instance may have replaced them.
    fn pinned(&self, id: &BlobId) -> Result<Vec<String>, ProviderError> {
        Ok(self.pins(id)?.0)
    }

    /// The messages holding pinned blob `id`, oldest first, and the
    /// [stale pins](Message::stale_pin).
    fn pins(&self, id: &BlobId) -> Result<(Vec<String>, Vec<String>), ProviderError> {
        let mut found = Vec::new();
        let mut stale = Vec::new();
        let url = format!("{}/messages/pins", self.channel_url);
        let limit = PINS_PAGE.to_string();
        let mut before: Option<String> = None;
        loop {
            let mut query = vec![("limit", limit.as_str())];
            if let Some(before) = &before {
                query.push(("before", before));
            }
            let page: PinsPage = Self::json(&self.get(LIST_PINS, id, &url, &query)?)?;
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
        // Message IDs grow with time.
        found.sort_by_key(|m| (m.len(), m.clone()));
        Ok((found, stale))
    }

    /// The messages among the channel's newest that hold blob `id`: where a
    /// blob is whose upload was never recorded.
    fn recent(&self, id: &BlobId) -> Result<Vec<String>, ProviderError> {
        let url = format!("{}/messages", self.channel_url);
        let messages: Vec<Message> =
            Self::json(&self.get(LIST_MESSAGES, id, &url, &[("limit", "100")])?)?;
        self.keep_links(&messages);
        Ok(messages
            .into_iter()
            .filter(|m| m.holds(id))
            .map(|m| m.id)
            .collect())
    }

    fn keep_links(&self, messages: &[Message]) {
        let mut links = self.links();
        for message in messages {
            links.keep(message);
        }
    }

    /// Downloads blob `id` by its signed `link`, which takes no token.
    fn download(&self, link: &str) -> Result<Reply, ProviderError> {
        self.send(DOWNLOAD, || self.agent.get(link).call())
    }

    /// The bot's user ID.
    fn me(&self) -> Result<&str, ProviderError> {
        if let Some(me) = self.me.get() {
            return Ok(me);
        }
        let me: Author = Self::json(&self.get(ME, "the bot", &self.me_url, &[])?)?;
        Ok(self.me.get_or_init(|| me.id))
    }

    /// The messages holding blob `id`, oldest first.
    fn messages_holding(
        &self,
        id: &BlobId,
        at: Option<&Locator>,
    ) -> Result<Vec<String>, ProviderError> {
        if FOUND_BY_ID.contains(&id) {
            return self.pinned(id);
        }
        if let Some(Locator(message)) = at {
            return Ok(vec![message.clone()]);
        }
        let mut found = self.recent(id)?;
        found.reverse();
        Ok(found)
    }
}

impl Provider for DiscordProvider {
    fn put_blob(&self, id: &BlobId, data: &[u8]) -> Result<Option<Locator>, ProviderError> {
        if !FOUND_BY_ID.contains(&id) {
            return Ok(Some(Locator(self.post(id, data)?)));
        }
        // Pinned before the old copy goes, so a failure leaves one in place.
        let (old, stale) = self.pins(id)?;
        let message = self.post(id, data)?;
        if let Err(e) = self.pin(&message) {
            let _ = self.delete_message(&message);
            return Err(e);
        }
        // The newest pinned copy is the one read, so a stale copy that will
        // not delete is left to delete next time.
        for stale in old.into_iter().chain(stale) {
            let _ = self.delete_message(&stale);
        }
        Ok(Some(Locator(message)))
    }

    fn get_blob(&self, id: &BlobId, at: Option<&Locator>) -> Result<Vec<u8>, ProviderError> {
        let Some(message) = self.messages_holding(id, at)?.pop() else {
            return Err(ProviderError::NotFound(id.to_owned()));
        };
        let kept = self.links().get(&message, id);
        if let Some(link) = kept {
            let reply = self.download(&link)?;
            // A link refused may have gone stale early: ask for a new one.
            if !matches!(reply.status, 403 | 404) {
                return self.succeeded(reply, id);
            }
            self.links().forget(&message);
        }
        let url = format!("{}/messages/{message}", self.channel_url);
        let message: Message = Self::json(&self.get(GET_MESSAGE, id, &url, &[])?)?;
        self.links().keep(&message);
        let Some(attachment) = message.attachments.into_iter().find(|a| a.filename == id) else {
            return Err(ProviderError::NotFound(id.to_owned()));
        };
        let reply = self.download(&attachment.url)?;
        self.succeeded(reply, id)
    }

    fn delete_blob(&self, id: &BlobId, at: Option<&Locator>) -> Result<(), ProviderError> {
        for message in self.messages_holding(id, at)? {
            self.delete_message(&message)?;
        }
        Ok(())
    }

    fn free_space(&self) -> Result<Option<u64>, ProviderError> {
        Ok(None)
    }

    /// The bot's own messages, newest first, a hundred at a time, Discord's
    /// most; `next` is the oldest message read.
    fn list_blobs(&self, from: Option<&str>) -> Result<BlobPage, ProviderError> {
        const PAGE: usize = 100;
        let me = self.me()?.to_owned();
        let url = format!("{}/messages", self.channel_url);
        let limit = PAGE.to_string();
        let mut query = vec![("limit", limit.as_str())];
        if let Some(from) = from {
            query.push(("before", from));
        }
        let messages: Vec<Message> =
            Self::json(&self.get(LIST_MESSAGES, "the channel", &url, &query)?)?;
        self.keep_links(&messages);
        let next = (messages.len() == PAGE)
            .then(|| messages.last().map(|m| m.id.clone()))
            .flatten();
        let blobs = messages
            .into_iter()
            .filter(|m| m.author.as_ref().is_some_and(|a| a.id == me))
            .flat_map(|m| {
                let at = Locator(m.id);
                m.attachments
                    .into_iter()
                    .filter(|a| listed_name(&a.filename))
                    .map(move |a| ListedBlob {
                        id: a.filename,
                        at: Some(at.clone()),
                    })
            })
            .collect();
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

/// A `multipart/form-data` body posting `data` as the attachment `id`.
fn multipart(id: &BlobId, data: &[u8]) -> Result<(String, Vec<u8>), ProviderError> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|e| ProviderError::Io(std::io::Error::other(e)))?;
    let boundary = format!("zenkumo-{}", hex::encode(random));
    let payload = serde_json::json!({ "attachments": [{ "id": 0, "filename": id }] });
    let mut body = Vec::with_capacity(data.len() + 512);
    body.extend(
        format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"payload_json\"\r\n\
             Content-Type: application/json\r\n\r\n\
             {payload}\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"files[0]\"; filename=\"{id}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend(data);
    body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

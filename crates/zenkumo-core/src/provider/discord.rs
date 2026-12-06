//! The Discord Provider: a bot posting into one channel of a server the user
//! owns. Each blob is the single attachment on its own message, named by its
//! [`BlobId`]; the message ID is the blob's [`Locator`].
//!
//! Attachment download links expire, so none is ever kept: every read asks
//! Discord for the message afresh. The two blobs Zenkumo finds without a
//! Locator, the Owner Marker and the Catalog Snapshot index, are pinned and
//! found by listing the pins; a channel holds no other pins of Zenkumo's.
//! Discord does not meter storage, so it reports no free space.
//!
//! Connecting makes no request. Adding the account checks the bot's
//! permissions anyway: writing the Owner Marker reads the pins, posts and
//! pins.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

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
    /// Until when Discord asked for no more requests.
    blocked_until: Mutex<Option<Instant>>,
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
            blocked_until: Mutex::default(),
        }
    }

    fn blocked_until(&self) -> MutexGuard<'_, Option<Instant>> {
        self.blocked_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sends a request, waiting out Discord's rate limits.
    fn send(
        &self,
        request: impl Fn() -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Reply, ProviderError> {
        let mut rate_limited = 0;
        loop {
            // Kept once passed, so a wait refused as too long still holds.
            let blocked_until = *self.blocked_until();
            if let Some(until) = blocked_until {
                wait(until.saturating_duration_since(Instant::now()))?;
            }
            let mut response = request().map_err(|e| unreachable_discord(&e))?;
            let header = |name: &str| {
                response
                    .headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<f64>().ok())
            };
            let retry_after = header("retry-after");
            if header("x-ratelimit-remaining") == Some(0.0)
                && let Some(reset_after) = header("x-ratelimit-reset-after")
            {
                *self.blocked_until() = Some(Instant::now() + seconds(reset_after));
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
            let retry_after = serde_json::from_slice::<RateLimited>(&body)
                .map(|r| r.retry_after)
                .ok()
                .or(retry_after)
                .unwrap_or(1.0);
            wait(seconds(retry_after))?;
        }
    }

    /// Sends an authorised request to the API and checks it succeeded;
    /// `missing` is what a 404 reports as not found.
    fn api(
        &self,
        missing: &str,
        request: impl Fn(&str) -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Vec<u8>, ProviderError> {
        let reply = self.send(|| request(&self.auth))?;
        self.succeeded(reply, missing)
    }

    /// GETs `url` from the API with the `query` pairs encoded.
    fn get(
        &self,
        missing: &str,
        url: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<u8>, ProviderError> {
        self.api(missing, |auth| {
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
        let reply = self.api(id, |auth| {
            self.agent
                .post(&url)
                .header("Authorization", auth)
                .content_type(&content_type)
                .send(&body[..])
        })?;
        Ok(Self::json::<Message>(&reply)?.id)
    }

    fn pin(&self, message: &str) -> Result<(), ProviderError> {
        let url = format!("{}/messages/pins/{message}", self.channel_url);
        self.api(message, |auth| {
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
        let after: Vec<Message> =
            Self::json(&self.get(message, &url, &[("after", message), ("limit", "50")])?)?;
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
        match self.api(message, |auth| {
            self.agent.delete(&url).header("Authorization", auth).call()
        }) {
            Ok(_) | Err(ProviderError::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }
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
            let page: PinsPage = Self::json(&self.get(id, &url, &query)?)?;
            for pin in &page.items {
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
        let messages: Vec<Message> = Self::json(&self.get(id, &url, &[("limit", "100")])?)?;
        Ok(messages
            .into_iter()
            .filter(|m| m.holds(id))
            .map(|m| m.id)
            .collect())
    }

    /// The bot's user ID.
    fn me(&self) -> Result<&str, ProviderError> {
        if let Some(me) = self.me.get() {
            return Ok(me);
        }
        let me: Author = Self::json(&self.get("the bot", &self.me_url, &[])?)?;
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
        let url = format!("{}/messages/{message}", self.channel_url);
        let message: Message = Self::json(&self.get(id, &url, &[])?)?;
        let Some(attachment) = message.attachments.into_iter().find(|a| a.filename == id) else {
            return Err(ProviderError::NotFound(id.to_owned()));
        };
        // The download link is signed; it takes no token.
        let reply = self.send(|| self.agent.get(&attachment.url).call())?;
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
        let messages: Vec<Message> = Self::json(&self.get("the channel", &url, &query)?)?;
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

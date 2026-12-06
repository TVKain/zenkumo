//! A fake Discord API, served in-process for tests: a server of channels
//! and categories, messages with one attachment each, pins, download links that expire on demand,
//! rate limits on demand, and uploads held unanswered on demand, so a test
//! can kill the process that made one.

use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tiny_http::{Header, Method, Request, Response, Server};

use crate::provider::{BotToken, Login};

pub const TOKEN: &str = "fake-bot-token";
pub const CHANNEL: &str = "4242";
/// The server the bot is in; [`CHANNEL`] is one of its channels.
pub const GUILD: &str = "5151";
/// The bot's user ID, as `/users/@me` gives it.
const BOT: &str = "77";
/// Whoever else posts in the channel.
const SOMEONE_ELSE: &str = "88";

/// Discord's attachment limit without Nitro.
const UPLOAD_LIMIT: usize = 10 * 1024 * 1024;
/// Discord's most attachments on a message.
const MAX_ATTACHMENTS: usize = 10;
/// Discord's largest request posting a message.
const REQUEST_LIMIT: usize = 25 * 1024 * 1024;

/// How long a rate-limited request is told to wait.
const RETRY_AFTER: Duration = Duration::from_millis(30);

pub struct FakeDiscord {
    server: Arc<Server>,
    state: Arc<Mutex<State>>,
    hold: Arc<Hold>,
    thread: Option<JoinHandle<()>>,
    base: String,
}

#[derive(Default)]
struct State {
    next_id: u64,
    messages: BTreeMap<u64, Stored>,
    /// The server's channels and categories, by ID.
    channels: BTreeMap<u64, FakeChannel>,
    /// Answers requests to make channels with 403, as for a bot without
    /// Manage Channels.
    deny_manage_channels: bool,
    /// The permission overwrites each channel was made with.
    overwrites: HashMap<u64, serde_json::Value>,
    /// Bumped to expire every download link handed out so far.
    links_issued: u64,
    /// The next this many API requests are rate limited.
    rate_limit_next: u32,
    rate_limited: u32,
    /// Each route's bucket, if buckets are on.
    buckets: Option<Buckets>,
    /// Requests made while their bucket was empty.
    ignored_limits: u32,
    pins_page: Option<usize>,
    next_pin: u64,
    /// Store the next upload, then answer it with a server error.
    lose_next_upload_reply: bool,
    /// Until when the last 429 asked for no requests.
    retry_after: Option<Instant>,
    deny_pins: bool,
    undeletable: Option<u64>,
    /// How long each request takes to answer.
    latency: Duration,
    /// How long a download link is signed for; a day if not set.
    link_lifetime: Option<Duration>,
    /// Requests to read one message.
    message_reads: u32,
    /// Requests to list a channel's pins.
    pin_listings: u32,
    /// Downloads by a signed link.
    downloads: u32,
}

/// Discord's per-route rate limits: each route, such as posting a message
/// or reading one, has a bucket of its own.
struct Buckets {
    size: u32,
    /// How long a spent bucket takes to refill.
    refill: Duration,
    by_route: HashMap<String, Bucket>,
}

#[derive(Clone, Copy)]
struct Bucket {
    left: u32,
    refills: Instant,
}

struct Stored {
    channel: u64,
    /// Its attachments, by file name.
    files: Vec<(String, Vec<u8>)>,
    /// Order it was pinned in, if pinned.
    pinned: Option<u64>,
    /// The message this one announces was pinned: a system notice.
    notice_for: Option<u64>,
    /// Posted by someone other than the bot.
    others: bool,
}

/// The upload to hold unanswered, if any, and whether it has arrived.
#[derive(Default)]
struct Hold {
    state: Mutex<HoldState>,
    changed: Condvar,
}

#[derive(Default)]
struct HoldState {
    /// Uploads with this file name prefix are counted down; the one that
    /// reaches zero is held.
    target: Option<(String, u32)>,
    reached: bool,
    released: bool,
}

impl Hold {
    /// Holds this upload, of `filename`, if it is the one to hold, until
    /// it is released.
    fn wait_if_held(&self, filename: &str) {
        let mut hold = lock(&self.state);
        let Some((prefix, left)) = &mut hold.target else {
            return;
        };
        if !filename.starts_with(prefix.as_str()) {
            return;
        }
        *left -= 1;
        if *left > 0 {
            return;
        }
        hold.target = None;
        hold.reached = true;
        self.changed.notify_all();
        while !hold.released {
            hold = self
                .changed
                .wait(hold)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn release(&self) {
        let mut hold = lock(&self.state);
        hold.target = None;
        hold.released = true;
        self.changed.notify_all();
    }
}

/// An upload the fake is holding unanswered; released when dropped.
pub struct HeldUpload {
    hold: Arc<Hold>,
}

impl HeldUpload {
    /// Waits until the held upload has arrived.
    ///
    /// # Panics
    /// If it has not arrived within 20 seconds.
    pub fn wait_until_reached(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut hold = lock(&self.hold.state);
        while !hold.reached {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "the upload to hold never arrived");
            hold = self
                .hold
                .changed
                .wait_timeout(hold, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Drop for HeldUpload {
    fn drop(&mut self) {
        self.hold.release();
    }
}

/// A channel or category of the fake's server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeChannel {
    pub id: String,
    pub name: String,
    pub category: bool,
    pub parent: Option<String>,
}

/// A stored message as a test sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeMessage {
    pub id: String,
    /// The channel it is in.
    pub channel: String,
    /// Its first attachment's file name; empty if it has none.
    pub filename: String,
    /// Every attachment's file name.
    pub filenames: Vec<String>,
    pub pinned: bool,
    /// A system notice that a message was pinned.
    pub notice: bool,
}

impl FakeDiscord {
    /// Starts serving on a free local port, until dropped.
    ///
    /// # Panics
    /// If no local port is free.
    #[must_use]
    pub fn start() -> FakeDiscord {
        let server = Arc::new(Server::http("127.0.0.1:0").expect("a free local port"));
        let base = format!("http://{}", server.server_addr());
        let channel = FakeChannel {
            id: CHANNEL.into(),
            name: "zenkumo".into(),
            category: false,
            parent: None,
        };
        let state = Arc::new(Mutex::new(State {
            next_id: 1_000_000_000_000_000_000,
            channels: BTreeMap::from([(CHANNEL.parse().expect("an ID"), channel)]),
            ..State::default()
        }));
        let hold = Arc::new(Hold::default());
        let thread = {
            let (server, state, hold, base) =
                (server.clone(), state.clone(), hold.clone(), base.clone());
            std::thread::spawn(move || {
                // Each on its own thread, as Discord answers requests at
                // once.
                for request in server.incoming_requests() {
                    let (state, hold, base) = (state.clone(), hold.clone(), base.clone());
                    std::thread::spawn(move || handle(&state, &hold, &base, request));
                }
            })
        };
        FakeDiscord {
            server,
            state,
            hold,
            thread: Some(thread),
            base,
        }
    }

    /// Stops answering the `nth` upload from now whose file name starts with
    /// `prefix` (`""` for any), until the returned [`HeldUpload`] is dropped.
    /// Meanwhile the fake answers nothing else either.
    ///
    /// # Panics
    /// If `nth` is 0.
    #[must_use]
    pub fn hold_upload(&self, prefix: &str, nth: u32) -> HeldUpload {
        assert!(nth > 0, "uploads are counted from 1");
        *lock(&self.hold.state) = HoldState {
            target: Some((prefix.to_owned(), nth)),
            ..HoldState::default()
        };
        HeldUpload {
            hold: Arc::clone(&self.hold),
        }
    }

    /// A login for the fake's channel.
    #[must_use]
    pub fn login(&self) -> Login {
        self.login_to(CHANNEL, TOKEN)
    }

    #[must_use]
    pub fn login_to(&self, channel: &str, token: &str) -> Login {
        Login::Discord {
            token: BotToken(token.to_owned()),
            channel: channel.to_owned(),
            category: None,
            api: Some(self.api()),
        }
    }

    /// A login to make a Storage Account of `channels` channels in the
    /// fake's server.
    #[must_use]
    pub fn login_to_server(&self, channels: u32) -> Login {
        Login::DiscordServer {
            token: BotToken(TOKEN.to_owned()),
            server: GUILD.to_owned(),
            channels,
            api: Some(self.api()),
        }
    }

    /// The server's channels and categories, oldest first.
    #[must_use]
    pub fn channels(&self) -> Vec<FakeChannel> {
        self.state().channels.values().cloned().collect()
    }

    /// The text channels in the category named `name`, oldest first.
    #[must_use]
    pub fn channels_in(&self, name: &str) -> Vec<FakeChannel> {
        let channels = self.channels();
        let Some(category) = channels.iter().find(|c| c.category && c.name == name) else {
            return Vec::new();
        };
        channels
            .iter()
            .filter(|c| c.parent.as_ref() == Some(&category.id))
            .cloned()
            .collect()
    }

    /// The permission overwrites channel `id` was made with.
    #[must_use]
    pub fn overwrites(&self, id: &str) -> serde_json::Value {
        let id: u64 = id.parse().expect("a channel ID");
        self.state()
            .overwrites
            .get(&id)
            .cloned()
            .unwrap_or_default()
    }

    /// Makes a text channel named `name` in category `parent`, as by hand;
    /// returns its ID.
    #[must_use]
    pub fn add_channel(&self, name: &str, parent: &str) -> String {
        let mut state = self.state();
        state.next_id += 1;
        let id = state.next_id;
        state.channels.insert(
            id,
            FakeChannel {
                id: id.to_string(),
                name: name.into(),
                category: false,
                parent: Some(parent.into()),
            },
        );
        id.to_string()
    }

    /// Refuses to make channels, as for a bot without Manage Channels.
    pub fn deny_manage_channels(&self) {
        self.state().deny_manage_channels = true;
    }

    /// The fake's API base URL.
    #[must_use]
    pub fn api(&self) -> String {
        format!("{}/api", self.base)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Expires every download link handed out so far, as a day passing
    /// does on Discord.
    pub fn expire_links(&self) {
        self.state().links_issued += 1;
    }

    /// Signs download links handed out from now on for `lifetime`, rather
    /// than Discord's day.
    pub fn sign_links_for(&self, lifetime: Duration) {
        self.state().link_lifetime = Some(lifetime);
    }

    /// How many requests asked for one message, as a read without a kept
    /// download link does.
    #[must_use]
    pub fn message_reads(&self) -> u32 {
        self.state().message_reads
    }

    /// How many requests listed a channel's pins, as each Owner Marker
    /// check does.
    #[must_use]
    pub fn pin_listings(&self) -> u32 {
        self.state().pin_listings
    }

    /// How many blobs were downloaded by a signed link.
    #[must_use]
    pub fn downloads(&self) -> u32 {
        self.state().downloads
    }

    /// Rate limits the next `n` API requests.
    pub fn rate_limit_next(&self, n: u32) {
        self.state().rate_limit_next = n;
    }

    /// How many requests were answered 429.
    #[must_use]
    pub fn rate_limited(&self) -> u32 {
        self.state().rate_limited
    }

    /// Lets `size` requests through per route's bucket, announcing when
    /// one is spent.
    ///
    /// Requests made before their spent bucket refills, or before a 429's
    /// `retry_after` passes, are counted by [`FakeDiscord::ignored_limits`].
    pub fn use_buckets(&self, size: u32) {
        self.use_buckets_refilling(size, Duration::from_millis(50));
    }

    /// As [`FakeDiscord::use_buckets`], with a spent bucket taking `refill`
    /// to refill.
    pub fn use_buckets_refilling(&self, size: u32, refill: Duration) {
        self.state().buckets = Some(Buckets {
            size,
            refill,
            by_route: HashMap::new(),
        });
    }

    #[must_use]
    pub fn ignored_limits(&self) -> u32 {
        self.state().ignored_limits
    }

    /// Stores the next upload but answers it with a server error, as when
    /// a reply is lost on the way back.
    pub fn lose_next_upload_reply(&self) {
        self.state().lose_next_upload_reply = true;
    }

    /// Answers requests to pin with 403, as for a bot without the
    /// permission.
    pub fn deny_pins(&self) {
        self.state().deny_pins = true;
    }

    /// Answers requests to delete message `id` with a server error,
    /// deleting nothing.
    pub fn refuse_to_delete(&self, id: &str) {
        self.state().undeletable = Some(id.parse().expect("a message ID"));
    }

    /// Posts `n` messages from someone else into the channel.
    pub fn chat(&self, n: usize) {
        let mut state = self.state();
        for _ in 0..n {
            state.next_id += 1;
            let id = state.next_id;
            state.messages.insert(
                id,
                Stored {
                    channel: CHANNEL.parse().expect("an ID"),
                    files: vec![("cat.png".into(), b"meow".to_vec())],
                    pinned: None,
                    notice_for: None,
                    others: true,
                },
            );
        }
    }

    /// Posts and pins blob `filename`, as an older Zenkumo pinned its
    /// Catalog Snapshots.
    pub fn post_pinned(&self, filename: &str) {
        let mut state = self.state();
        state.next_id += 1;
        state.next_pin += 1;
        let (id, order) = (state.next_id, state.next_pin);
        state.messages.insert(
            id,
            Stored {
                channel: CHANNEL.parse().expect("an ID"),
                files: vec![(filename.into(), b"old".to_vec())],
                pinned: Some(order),
                notice_for: None,
                others: false,
            },
        );
    }

    /// Takes `latency` to answer each request. Requests are answered at
    /// once, each on its own thread.
    pub fn set_latency(&self, latency: Duration) {
        self.state().latency = latency;
    }

    /// Lists pins `n` to a page instead of 50.
    pub fn set_pins_page(&self, n: usize) {
        self.state().pins_page = Some(n);
    }

    /// Every message in the channel, oldest first.
    #[must_use]
    pub fn messages(&self) -> Vec<FakeMessage> {
        self.state()
            .messages
            .iter()
            .map(|(id, m)| FakeMessage {
                id: id.to_string(),
                channel: m.channel.to_string(),
                filename: m.files.first().map_or_else(String::new, |f| f.0.clone()),
                filenames: m.files.iter().map(|f| f.0.clone()).collect(),
                pinned: m.pinned.is_some(),
                notice: m.notice_for.is_some(),
            })
            .collect()
    }

    /// Deletes a message behind Zenkumo's back.
    pub fn delete(&self, id: &str) {
        let id: u64 = id.parse().expect("a message ID");
        self.state().messages.remove(&id);
    }
}

impl Drop for FakeDiscord {
    fn drop(&mut self) {
        self.hold.release();
        self.server.unblock();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

type Reply = Response<Cursor<Vec<u8>>>;

fn handle(state: &Mutex<State>, hold: &Hold, base: &str, mut request: Request) {
    // An upload's body is read first, so it can be held by its file name
    // before anything else is answered.
    let mut body = Vec::new();
    if *request.method() == Method::Post {
        let _ = request.as_reader().read_to_end(&mut body);
        let files = request_header(&request, "Content-Type")
            .and_then(|t| t.split_once("boundary="))
            .map_or_else(Vec::new, |(_, boundary)| attachments(&body, boundary));
        for (filename, _) in &files {
            hold.wait_if_held(filename);
        }
    }
    let latency = lock(state).latency;
    std::thread::sleep(latency);
    let reply = answer(&mut lock(state), base, &mut request, &body);
    let _ = request.respond(reply);
}

fn json(status: u16, value: &serde_json::Value) -> Reply {
    Response::from_data(value.to_string())
        .with_status_code(status)
        .with_header(header("Content-Type", "application/json"))
}

fn error(status: u16, code: u32) -> Reply {
    json(
        status,
        &serde_json::json!({ "message": format!("{status}"), "code": code }),
    )
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("a valid header")
}

fn request_header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn answer(state: &mut State, base: &str, request: &mut Request, body: &[u8]) -> Reply {
    let url = request.url().to_owned();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    if let Some(link) = path.strip_prefix("/cdn/") {
        state.downloads += 1;
        return download(state, link);
    }
    if request_header(request, "Authorization") != Some(&format!("Bot {TOKEN}")) {
        return error(401, 0);
    }
    let now = Instant::now();
    if state.retry_after.is_some_and(|until| now < until) {
        state.ignored_limits += 1;
    }
    if state.rate_limit_next > 0 {
        state.rate_limit_next -= 1;
        state.rate_limited += 1;
        state.retry_after = Some(now + RETRY_AFTER);
        return json(
            429,
            &serde_json::json!({
                "message": "You are being rate limited.",
                "retry_after": RETRY_AFTER.as_secs_f64(),
                "global": false,
            }),
        );
    }
    // Discord limits each channel apart: its ID is the route's major
    // parameter.
    let major = path
        .strip_prefix("/api/channels/")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or("");
    let route = route_of(request.method(), path);
    let bucket = spend_bucket(state, &route, major);
    if path == "/api/users/@me" {
        return json(200, &serde_json::json!({ "id": BOT }));
    }
    if path == format!("/api/guilds/{GUILD}/channels") {
        return with_bucket(on_guild(state, request, body), bucket);
    }
    if let Some(id) = major
        .parse::<u64>()
        .ok()
        .filter(|id| state.channels.contains_key(id))
        && path == format!("/api/channels/{id}")
    {
        return with_bucket(on_channel(state, request, id), bucket);
    }
    let text_channel = |id: &u64| state.channels.get(id).is_some_and(|c| !c.category);
    let Some(channel) = major.parse::<u64>().ok().filter(text_channel) else {
        return error(404, 10003);
    };
    let prefix = format!("/api/channels/{channel}/");
    let Some(route) = path.strip_prefix(&prefix) else {
        return error(404, 0);
    };
    let route: Vec<&str> = route.split('/').collect();
    let method = request.method().clone();
    let reply = match (method, route.as_slice()) {
        (Method::Post, ["messages"]) => post(state, base, request, body, channel),
        (Method::Get, ["messages"]) => list_messages(state, base, query, channel),
        (Method::Get, ["messages", "pins"]) => {
            state.pin_listings += 1;
            pins(state, base, query, channel)
        }
        (Method::Put, ["messages", "pins", _]) if state.deny_pins => error(403, 50013),
        (Method::Delete, ["messages", id]) if state.undeletable == id.parse().ok() => error(500, 0),
        (Method::Put, ["messages", "pins", id]) => pin(state, id, channel),
        (Method::Get, ["messages", id]) => match find(state, id) {
            Some(id) => {
                state.message_reads += 1;
                json(200, &message_json(state, base, id, &state.messages[&id]))
            }
            None => error(404, 10008),
        },
        (Method::Delete, ["messages", id]) => match find(state, id) {
            Some(id) => {
                state.messages.remove(&id);
                Response::from_data(Vec::new()).with_status_code(204)
            }
            None => error(404, 10008),
        },
        _ => error(404, 0),
    };
    with_bucket(reply, bucket)
}

/// Reads channel or category `id`, or deletes it with what is in it.
fn on_channel(state: &mut State, request: &Request, id: u64) -> Reply {
    let found = serde_json::json!({ "id": id.to_string(), "guild_id": GUILD });
    match request.method() {
        Method::Get => json(200, &found),
        Method::Delete => {
            state.channels.remove(&id);
            state.messages.retain(|_, m| m.channel != id);
            json(200, &found)
        }
        _ => error(405, 0),
    }
}

/// The channel's newest messages, as the query says.
fn list_messages(state: &State, base: &str, query: &str, channel: u64) -> Reply {
    let after = param(query, "after").and_then(|a| a.parse::<u64>().ok());
    let before = param(query, "before").and_then(|b| b.parse::<u64>().ok());
    let limit = param(query, "limit")
        .and_then(|l| l.parse::<usize>().ok())
        .unwrap_or(50)
        .min(100);
    let newest: Vec<_> = state
        .messages
        .iter()
        .rev()
        .filter(|(_, m)| m.channel == channel)
        .filter(|(id, _)| after.is_none_or(|a| **id > a))
        .filter(|(id, _)| before.is_none_or(|b| **id < b))
        .take(limit)
        .map(|(id, m)| message_json(state, base, *id, m))
        .collect();
    json(200, &serde_json::Value::Array(newest))
}

/// Pins message `id`, announcing it in `channel` as Discord does.
fn pin(state: &mut State, id: &str, channel: u64) -> Reply {
    let Some(id) = find(state, id) else {
        return error(404, 10008);
    };
    state.next_pin += 1;
    let order = state.next_pin;
    let m = state.messages.get_mut(&id).expect("found");
    if m.pinned.is_none() {
        m.pinned = Some(order);
        state.next_id += 1;
        let notice = state.next_id;
        state.messages.insert(
            notice,
            Stored {
                channel,
                files: Vec::new(),
                pinned: None,
                notice_for: Some(id),
                others: false,
            },
        );
    }
    Response::from_data(Vec::new()).with_status_code(204)
}

/// Lists the server's channels, or makes one.
fn on_guild(state: &mut State, request: &Request, body: &[u8]) -> Reply {
    let listed = |id: &u64, c: &FakeChannel| {
        serde_json::json!({
            "id": id.to_string(),
            "type": if c.category { 4 } else { 0 },
            "name": c.name,
            "guild_id": GUILD,
            "parent_id": c.parent,
        })
    };
    if *request.method() == Method::Get {
        let all: Vec<_> = state.channels.iter().map(|(id, c)| listed(id, c)).collect();
        return json(200, &serde_json::Value::Array(all));
    }
    if *request.method() != Method::Post {
        return error(405, 0);
    }
    if state.deny_manage_channels {
        return error(403, 50013);
    }
    if state.channels.len() >= 500 {
        return error(400, 30013);
    }
    let Ok(asked) = serde_json::from_slice::<serde_json::Value>(body) else {
        return error(400, 50035);
    };
    let category = asked["type"] == 4;
    let mut name = asked["name"].as_str().unwrap_or_default().to_owned();
    if !category {
        // Discord's text channel names are lower case.
        name = name.to_lowercase();
    }
    state.next_id += 1;
    let id = state.next_id;
    let channel = FakeChannel {
        id: id.to_string(),
        name,
        category,
        parent: asked["parent_id"].as_str().map(str::to_owned),
    };
    state
        .overwrites
        .insert(id, asked["permission_overwrites"].clone());
    let reply = json(201, &listed(&id, &channel));
    state.channels.insert(id, channel);
    reply
}

/// Says in `reply`'s headers what is left of the bucket it counted against.
fn with_bucket(reply: Reply, bucket: Option<(String, Bucket, Duration)>) -> Reply {
    match bucket {
        Some((name, b, reset_after)) => reply
            .with_header(header("X-RateLimit-Bucket", &name))
            .with_header(header("X-RateLimit-Remaining", &b.left.to_string()))
            .with_header(header(
                "X-RateLimit-Reset-After",
                &reset_after.as_secs_f64().to_string(),
            )),
        None => reply,
    }
}

/// The route a request counts against: its method and path, with IDs left
/// out, as `GET /api/channels/:id/messages/:id`.
fn route_of(method: &Method, path: &str) -> String {
    let path: Vec<&str> = path
        .split('/')
        .map(|part| {
            if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
                ":id"
            } else {
                part
            }
        })
        .collect();
    format!("{method} {}", path.join("/"))
}

/// Spends one request from `route`'s bucket, if buckets are on; returns the
/// bucket's name, what is left, and how long until it refills.
fn spend_bucket(state: &mut State, route: &str, major: &str) -> Option<(String, Bucket, Duration)> {
    let buckets = state.buckets.as_mut()?;
    let now = Instant::now();
    let key = format!("{route} {major}");
    let bucket = buckets.by_route.entry(key).or_insert(Bucket {
        left: buckets.size,
        refills: now,
    });
    if bucket.left == 0 && now >= bucket.refills {
        bucket.left = buckets.size;
    }
    if bucket.left == 0 {
        state.ignored_limits += 1;
    } else {
        bucket.left -= 1;
        if bucket.left == 0 {
            bucket.refills = now + buckets.refill;
        }
    }
    let bucket = *bucket;
    // Discord names a bucket with an opaque hash, the same on every
    // channel; any string unique to the route does.
    let name = hex::encode(route);
    Some((name, bucket, bucket.refills.saturating_duration_since(now)))
}

fn find(state: &State, id: &str) -> Option<u64> {
    id.parse().ok().filter(|id| state.messages.contains_key(id))
}

fn message_json(state: &State, base: &str, id: u64, m: &Stored) -> serde_json::Value {
    if let Some(pinned) = m.notice_for {
        return serde_json::json!({
            "id": id.to_string(),
            "type": 6,
            "channel_id": m.channel.to_string(),
            "author": { "id": BOT },
            "pinned": false,
            "attachments": [],
            "message_reference": {
                "type": 0,
                "channel_id": m.channel.to_string(),
                "message_id": pinned.to_string(),
            },
        });
    }
    let links = state.links_issued;
    let lifetime = state.link_lifetime.unwrap_or(Duration::from_hours(24));
    let expires = (std::time::SystemTime::now() + lifetime)
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs();
    serde_json::json!({
        "id": id.to_string(),
        "type": 0,
        "channel_id": m.channel.to_string(),
        "author": { "id": if m.others { SOMEONE_ELSE } else { BOT } },
        "pinned": m.pinned.is_some(),
        "attachments": m.files.iter().enumerate().map(|(n, (filename, data))| serde_json::json!({
            "id": format!("{id}{n}"),
            "filename": filename,
            "size": data.len(),
            "url": format!("{base}/cdn/{links}/{id}/{filename}?ex={expires:x}&is=0&hm=signed"),
        })).collect::<Vec<_>>(),
    })
}

fn download(state: &State, link: &str) -> Reply {
    let mut parts = link.split('/');
    let (Some(issued), Some(id), Some(filename)) = (parts.next(), parts.next(), parts.next())
    else {
        return error(404, 0);
    };
    if issued != state.links_issued.to_string() {
        return Response::from_data(&b"This content is no longer available."[..])
            .with_status_code(404);
    }
    let filename = filename.split('?').next().unwrap_or_default();
    match id
        .parse()
        .ok()
        .and_then(|id: u64| state.messages.get(&id))
        .and_then(|m| m.files.iter().find(|f| f.0 == filename))
    {
        Some((_, data)) => Response::from_data(data.clone()),
        None => error(404, 0),
    }
}

fn post(state: &mut State, base: &str, request: &Request, body: &[u8], channel: u64) -> Reply {
    let Some(boundary) = request_header(request, "Content-Type")
        .and_then(|t| t.split_once("boundary="))
        .map(|(_, b)| b.to_owned())
    else {
        return error(400, 50035);
    };
    let files = attachments(body, &boundary);
    if files.is_empty() {
        return error(400, 50035);
    }
    if files.len() > MAX_ATTACHMENTS {
        return error(400, 30015);
    }
    let total: usize = files.iter().map(|f| f.1.len()).sum();
    if files.iter().any(|f| f.1.len() > UPLOAD_LIMIT) || total > REQUEST_LIMIT {
        return error(413, 40005);
    }
    state.next_id += 1;
    let id = state.next_id;
    let stored = Stored {
        channel,
        files,
        pinned: None,
        notice_for: None,
        others: false,
    };
    let reply = if std::mem::take(&mut state.lose_next_upload_reply) {
        error(500, 0)
    } else {
        json(200, &message_json(state, base, id, &stored))
    };
    state.messages.insert(id, stored);
    reply
}

/// The files in a `multipart/form-data` body, in order.
fn attachments(body: &[u8], boundary: &str) -> Vec<(String, Vec<u8>)> {
    let delimiter = format!("\r\n--{boundary}");
    let mut body = body.to_vec();
    body.splice(0..0, *b"\r\n");
    let mut files = Vec::new();
    let mut rest = &body[..];
    while let Some(start) = position(rest, delimiter.as_bytes()) {
        rest = &rest[start + delimiter.len()..];
        if rest.starts_with(b"--") {
            break;
        }
        let Some(headers_end) = position(rest, b"\r\n\r\n") else {
            break;
        };
        let headers = String::from_utf8_lossy(&rest[..headers_end]).into_owned();
        let content = &rest[headers_end + 4..];
        let Some(end) = position(content, delimiter.as_bytes()) else {
            break;
        };
        if headers.contains("name=\"files[")
            && let Some(filename) = headers.split("filename=\"").nth(1)
            && let Some(filename) = filename.split('"').next()
        {
            files.push((filename.to_owned(), content[..end].to_vec()));
        }
        rest = &content[end..];
    }
    files
}

fn position(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

const PIN_STAMP: &str = "2026-01-01T00:00:00.";

/// Decodes a query value: `%XX` escapes, and `+` for a space.
fn decode(value: &str) -> String {
    let mut out = Vec::new();
    let mut bytes = value.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'+' => out.push(b' '),
            b'%' => {
                let hex: String = bytes.by_ref().take(2).map(char::from).collect();
                out.push(u8::from_str_radix(&hex, 16).unwrap_or(b'?'));
            }
            b => out.push(b),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The value of query parameter `name`, as sent.
fn param<'q>(query: &'q str, name: &str) -> Option<&'q str> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
}

fn pins(state: &State, base: &str, query: &str, channel: u64) -> Reply {
    let param = |name: &str| param(query, name);
    let limit = param("limit")
        .and_then(|l| l.parse::<usize>().ok())
        .unwrap_or(50)
        .min(state.pins_page.unwrap_or(50));
    // Discord stamps pins with a timestamp such as
    // `2026-01-01T00:00:00.000007+00:00`; the order is the fraction.
    let before = match param("before").map(decode) {
        None => None,
        Some(stamp) => match stamp
            .strip_prefix(PIN_STAMP)
            .and_then(|s| s.strip_suffix("+00:00"))
            .and_then(|order| order.parse::<u64>().ok())
        {
            Some(order) => Some(order),
            None => return json(400, &serde_json::json!({ "message": "bad before" })),
        },
    };
    let mut pinned: Vec<_> = state
        .messages
        .iter()
        .filter(|(_, m)| m.channel == channel)
        .filter_map(|(id, m)| m.pinned.map(|order| (order, *id, m)))
        .filter(|(order, ..)| before.is_none_or(|b| *order < b))
        .collect();
    pinned.sort_by_key(|(order, ..)| std::cmp::Reverse(*order));
    let has_more = pinned.len() > limit;
    let items: Vec<_> = pinned
        .into_iter()
        .take(limit)
        .map(|(order, id, m)| {
            serde_json::json!({
                "pinned_at": format!("{PIN_STAMP}{order:06}+00:00"),
                "message": message_json(state, base, id, m),
            })
        })
        .collect();
    json(
        200,
        &serde_json::json!({ "items": items, "has_more": has_more }),
    )
}

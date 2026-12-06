//! A fake Discord served until killed, for CI's small Discord bench (#268):
//! it prints its API base URL, then answers each request after a
//! Discord-like latency, with a small rate-limit bucket.
//!
//!     cargo run -p zenkumo-core --features test-providers --example fake-discord
//!
//! Its channel is `4242` and its bot token `fake-bot-token`.

use std::io::Write;
use std::time::Duration;

use zenkumo_core::testing::FakeDiscord;

fn main() {
    let discord = FakeDiscord::start();
    discord.set_latency(Duration::from_millis(40));
    discord.use_buckets(5);
    println!("{}", discord.api());
    let _ = std::io::stdout().flush();
    loop {
        std::thread::park();
    }
}

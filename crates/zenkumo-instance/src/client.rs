//! A signed-in machine's side: reaching the Instance with its Sign-in
//! secret.

use std::io;
use std::net::IpAddr;
use std::time::Duration;

use serde::de::DeserializeOwned;
use ureq::Agent;
use ureq::http::{Response, Uri};
use ureq::tls::{RootCerts, TlsConfig};
use zenkumo_core::{AppPasswordSecret, SignInSecret, User};

use crate::admin::{Admin, Done};
pub mod files;

use crate::api::{
    self, About, AppPassword, AppPasswords, ChangePassword, HandOver, MadeAppPassword,
    NewAppPasswordRequest, NewSignIn, NewUser, Refusal, RefusalKind, ResetPassword, SetupRequest,
    SignInRequest, SignIns, Status, UnlockRequest, Users,
};

/// How long the Instance has to accept a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the Instance has to answer a request that does no long work.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The Instance answered, and said no.
    #[error("{0}")]
    Refused(String),
    /// The Instance said no, in a way asking again differently gets past
    /// (#258).
    #[error("{why}")]
    RefusedFor { why: String, kind: RefusalKind },
    /// The Instance knows no Sign-in with this secret: the machine was
    /// signed out, or never signed in.
    #[error("{0}")]
    NotSignedIn(String),
    /// The name or Password given is wrong.
    #[error("{0}")]
    WrongPassword(String),
    /// The Passphrase given to unlock with is not the drive's.
    #[error("{0}")]
    WrongPassphrase(String),
    /// The asking User's Role doesn't allow it, and why (#211).
    #[error("{0}")]
    NotAllowed(String),
    /// The Setup Code given is not the one the Instance logged.
    #[error("{0}")]
    WrongSetupCode(String),
    /// The Instance is locked: it serves nothing until it is unlocked.
    #[error("{0}")]
    Locked(String),
    /// Nothing is at this path on the drive.
    #[error("there is nothing at {0} on the drive")]
    NotFound(String),
    /// Something is already at this path on the drive.
    #[error("there is already something at {0} on the drive")]
    AlreadyThere(String),
    /// Too few Storage Accounts have room for every Replica of a write.
    #[error("not enough Storage Accounts have room: add one, or lower the Replication Factor")]
    NoRoom,
    #[error("`{url}` is not the URL of an Instance; give one such as https://zenkumo.example.com")]
    BadUrl { url: String },
    #[error(
        "{url} is plain HTTP to another machine, so the Sign-in secret, Password and Passphrase would cross the network unprotected; use https:// through a reverse proxy, or on a private network such as Tailscale pass --allow-plain-http"
    )]
    PlainHttp { url: String },
    #[error("cannot reach the Instance at {url}: {why}")]
    Unreachable { url: String, why: String },
    #[error(
        "the server at {url} is not a Zenkumo Instance, or not one this Zenkumo understands ({detail}); is the URL right?"
    )]
    Garbled { url: String, detail: String },
}

/// An App Password just made; its secret is not shown again.
#[derive(Debug)]
pub struct NewAppPassword {
    pub id: String,
    pub secret: AppPasswordSecret,
}

/// A connection from this machine to the Instance at one URL.
pub struct Client {
    url: String,
    secret: SignInSecret,
    /// For requests answered at once.
    quick: Agent,
    /// For administration, which may run as long as a scrub of the drive.
    patient: Agent,
    connect: Duration,
    answer: Duration,
}

/// Shows which Instance, never the Sign-in secret.
impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// A connection to the Instance at `url`. Plain `http://` is refused
    /// unless the Instance is on this machine or `allow_plain_http`.
    pub fn new(
        url: &str,
        secret: SignInSecret,
        allow_plain_http: bool,
    ) -> Result<Client, ClientError> {
        Client::with_timeouts(
            url,
            secret,
            allow_plain_http,
            CONNECT_TIMEOUT,
            ANSWER_TIMEOUT,
        )
    }

    /// Whether `url` is one [`Client::new`] takes.
    pub fn check_url(url: &str, allow_plain_http: bool) -> Result<(), ClientError> {
        let url = url.trim_end_matches('/');
        let bad_url = || ClientError::BadUrl {
            url: url.to_owned(),
        };
        let uri: Uri = url.parse().map_err(|_| bad_url())?;
        let host = uri.host().filter(|h| !h.is_empty()).ok_or_else(bad_url)?;
        match uri.scheme_str() {
            Some("https") => Ok(()),
            Some("http") if allow_plain_http || on_this_machine(host) => Ok(()),
            Some("http") => Err(ClientError::PlainHttp {
                url: url.to_owned(),
            }),
            _ => Err(bad_url()),
        }
    }

    fn with_timeouts(
        url: &str,
        secret: SignInSecret,
        allow_plain_http: bool,
        connect: Duration,
        answer: Duration,
    ) -> Result<Client, ClientError> {
        Client::check_url(url, allow_plain_http)?;
        let url = url.trim_end_matches('/').to_owned();
        let agent = |answer: Option<Duration>| -> Agent {
            Agent::config_builder()
                .http_status_as_error(false)
                .timeout_connect(Some(connect))
                .timeout_recv_response(answer)
                // WebDAV's PROPFIND, MKCOL and MOVE, for the drive's files.
                .allow_non_standard_methods(true)
                // The system's trusted certificates, so a private CA the
                // user installed works as well as a public one.
                .tls_config(
                    TlsConfig::builder()
                        .root_certs(RootCerts::PlatformVerifier)
                        .build(),
                )
                .build()
                .into()
        };
        Ok(Client {
            quick: agent(Some(answer)),
            patient: agent(None),
            url,
            secret,
            connect,
            answer,
        })
    }

    /// Makes a new Instance's Owner, one with no Users yet, with the
    /// one-time Setup Code from the Instance's log, and signs them in on
    /// this machine. The Passphrase creates the drive, or unlocks one made
    /// with `zenkumo init`. Returns the Sign-in's secret (#177, ADR 0013,
    /// ADR 0014).
    pub fn make_owner(
        url: &str,
        allow_plain_http: bool,
        setup: &SetupDetails<'_>,
        sign_in: &SignInDetails<'_>,
    ) -> Result<SignInSecret, ClientError> {
        let client = Client::new(url, SignInSecret::new(""), allow_plain_http)?;
        let response = client
            .quick
            .post(client.url(api::SETUP))
            .send_json(&SetupRequest {
                code: setup.code.to_owned(),
                passphrase: setup.passphrase.to_owned(),
                unlock_itself: setup.unlock_itself,
                sign_in: sign_in.request(),
            });
        let mut response = client.answer(response).map_err(|e| match e {
            // Refused for the Setup Code, or for the Passphrase of a drive
            // made with `zenkumo init`.
            ClientError::WrongPassphrase(why) if why.contains("Setup Code") => {
                ClientError::WrongSetupCode(why)
            }
            e => e,
        })?;
        let made: NewSignIn = client.json(&mut response)?;
        Ok(SignInSecret::new(made.secret))
    }

    /// The Instance's version and how far it is set up, asked of anyone
    /// (ADR 0015). An Instance before 1.5 has no answer: `NotFound`.
    pub fn about(url: &str, allow_plain_http: bool) -> Result<About, ClientError> {
        let client = Client::new(url, SignInSecret::new(""), allow_plain_http)?;
        let response = client.quick.get(client.url(api::ABOUT)).call();
        let mut response = client.answer(response)?;
        client.json(&mut response)
    }

    /// Signs a User in on this machine with their name and Password.
    /// Returns the Sign-in's secret.
    pub fn sign_in(
        url: &str,
        allow_plain_http: bool,
        sign_in: &SignInDetails<'_>,
    ) -> Result<SignInSecret, ClientError> {
        let client = Client::new(url, SignInSecret::new(""), allow_plain_http)?;
        let response = client
            .quick
            .post(client.url(api::SIGN_IN))
            .send_json(sign_in.request());
        let mut response = client.answer(response).map_err(wrong_password)?;
        let made: NewSignIn = client.json(&mut response)?;
        Ok(SignInSecret::new(made.secret))
    }

    /// Unlocks the Instance with the Passphrase.
    pub fn unlock(&self, passphrase: &str) -> Result<(), ClientError> {
        let request = UnlockRequest {
            passphrase: passphrase.to_owned(),
        };
        let response = self
            .quick
            .post(self.url(api::UNLOCK))
            .header("Authorization", self.authorization())
            .send_json(&request);
        self.answer(response).map(drop)
    }

    /// The drive's health.
    pub fn status(&self) -> Result<Status, ClientError> {
        let response = self
            .quick
            .get(self.url(api::STATUS))
            .header("Authorization", self.authorization())
            .call();
        let mut response = self.answer(response)?;
        self.json(&mut response)
    }

    /// Runs an administration command on the Instance.
    pub fn admin(&self, admin: &Admin) -> Result<Done, ClientError> {
        // A quick check first, since the command itself may rightly take
        // hours: a wrong or silent Instance fails here, in seconds.
        self.status()?;
        let response = self
            .patient
            .post(self.url(api::ADMIN))
            .header("Authorization", self.authorization())
            .send_json(admin);
        let mut response = self.answer(response)?;
        self.json(&mut response)
    }

    /// The signed-in User's Sign-ins, and which one this machine's is.
    pub fn sign_ins(&self) -> Result<SignIns, ClientError> {
        let response = self
            .quick
            .get(self.url(api::SIGN_INS))
            .header("Authorization", self.authorization())
            .call();
        let mut response = self.answer(response)?;
        self.json(&mut response)
    }

    /// Signs out one of the signed-in User's Sign-ins, by id.
    pub fn sign_out(&self, sign_in: &str) -> Result<(), ClientError> {
        let path = api::SIGN_IN_BY_ID.replace("{id}", &percent_encode(sign_in));
        let response = self
            .quick
            .delete(self.url(&path))
            .header("Authorization", self.authorization())
            .call();
        self.answer(response).map(drop)
    }

    /// Signs the signed-in User out on every machine, this one included.
    pub fn sign_out_everywhere(&self) -> Result<(), ClientError> {
        let response = self
            .quick
            .delete(self.url(api::SIGN_INS))
            .header("Authorization", self.authorization())
            .call();
        self.answer(response).map(drop)
    }

    /// Changes the signed-in User's Password, which signs out their other
    /// Sign-ins.
    pub fn change_password(&self, current: &str, new: &str) -> Result<(), ClientError> {
        let response = self
            .quick
            .post(self.url(api::PASSWORD))
            .header("Authorization", self.authorization())
            .send_json(&ChangePassword {
                current: current.to_owned(),
                new: new.to_owned(),
            });
        self.answer(response).map_err(wrong_password).map(drop)
    }

    /// Makes the signed-in User an App Password called `name`, for a file
    /// manager to reach the files with over WebDAV (#210).
    pub fn make_app_password(&self, name: &str) -> Result<NewAppPassword, ClientError> {
        let response = self
            .quick
            .post(self.url(api::APP_PASSWORDS))
            .header("Authorization", self.authorization())
            .send_json(&NewAppPasswordRequest {
                name: name.to_owned(),
            });
        let mut response = self.answer(response)?;
        let made: MadeAppPassword = self.json(&mut response)?;
        Ok(NewAppPassword {
            id: made.id,
            secret: AppPasswordSecret::new(made.secret),
        })
    }

    /// The signed-in User's App Passwords, the most recently used first.
    pub fn app_passwords(&self) -> Result<Vec<AppPassword>, ClientError> {
        let response = self
            .quick
            .get(self.url(api::APP_PASSWORDS))
            .header("Authorization", self.authorization())
            .call();
        let mut response = self.answer(response)?;
        let listed: AppPasswords = self.json(&mut response)?;
        Ok(listed.app_passwords)
    }

    /// Revokes one of the signed-in User's App Passwords, by id.
    pub fn revoke_app_password(&self, id: &str) -> Result<(), ClientError> {
        let path = api::APP_PASSWORD_BY_ID.replace("{id}", &percent_encode(id));
        let response = self
            .quick
            .delete(self.url(&path))
            .header("Authorization", self.authorization())
            .call();
        self.answer(response).map(drop)
    }

    /// Every User of the Instance and their Role, by name (#211).
    pub fn users(&self) -> Result<Vec<User>, ClientError> {
        let response = self
            .quick
            .get(self.url(api::USERS))
            .header("Authorization", self.authorization())
            .call();
        let mut response = self.answer(response).map_err(not_allowed)?;
        let listed: Users = self.json(&mut response)?;
        Ok(listed
            .users
            .into_iter()
            .map(|u| User {
                name: u.name,
                role: u.role,
            })
            .collect())
    }

    /// Adds a User, an Admin, with their first Password.
    pub fn add_user(&self, name: &str, password: &str) -> Result<(), ClientError> {
        let response = self
            .quick
            .post(self.url(api::USERS))
            .header("Authorization", self.authorization())
            .send_json(&NewUser {
                name: name.to_owned(),
                password: password.to_owned(),
            });
        self.answer(response).map_err(not_allowed).map(drop)
    }

    /// Removes a User, with their Sign-ins and App Passwords.
    pub fn remove_user(&self, name: &str) -> Result<(), ClientError> {
        let response = self
            .quick
            .delete(self.url(&user_path(api::USER, name, None)))
            .header("Authorization", self.authorization())
            .call();
        self.answer(response).map_err(not_allowed).map(drop)
    }

    /// Sets a User's Password without the old one, signing them out
    /// everywhere.
    pub fn reset_password_of(&self, name: &str, new: &str) -> Result<(), ClientError> {
        let response = self
            .quick
            .post(self.url(&user_path(api::USER_PASSWORD, name, None)))
            .header("Authorization", self.authorization())
            .send_json(&ResetPassword {
                password: new.to_owned(),
            });
        self.answer(response).map_err(not_allowed).map(drop)
    }

    /// A User's Sign-ins, the most recently used first.
    pub fn sign_ins_of(&self, name: &str) -> Result<Vec<api::SignIn>, ClientError> {
        let response = self
            .quick
            .get(self.url(&user_path(api::USER_SIGN_INS, name, None)))
            .header("Authorization", self.authorization())
            .call();
        let mut response = self.answer(response).map_err(not_allowed)?;
        let listed: SignIns = self.json(&mut response)?;
        Ok(listed.sign_ins)
    }

    /// Signs out one of a User's Sign-ins, by id.
    pub fn sign_out_of(&self, name: &str, sign_in: &str) -> Result<(), ClientError> {
        let path = user_path(api::USER_SIGN_IN_BY_ID, name, Some(sign_in));
        let response = self
            .quick
            .delete(self.url(&path))
            .header("Authorization", self.authorization())
            .call();
        self.answer(response).map_err(not_allowed).map(drop)
    }

    /// Signs a User out on every machine.
    pub fn sign_out_everywhere_of(&self, name: &str) -> Result<(), ClientError> {
        let response = self
            .quick
            .delete(self.url(&user_path(api::USER_SIGN_INS, name, None)))
            .header("Authorization", self.authorization())
            .call();
        self.answer(response).map_err(not_allowed).map(drop)
    }

    /// A User's App Passwords, the most recently used first.
    pub fn app_passwords_of(&self, name: &str) -> Result<Vec<AppPassword>, ClientError> {
        let response = self
            .quick
            .get(self.url(&user_path(api::USER_APP_PASSWORDS, name, None)))
            .header("Authorization", self.authorization())
            .call();
        let mut response = self.answer(response).map_err(not_allowed)?;
        let listed: AppPasswords = self.json(&mut response)?;
        Ok(listed.app_passwords)
    }

    /// Revokes one of a User's App Passwords, by id.
    pub fn revoke_app_password_of(&self, name: &str, id: &str) -> Result<(), ClientError> {
        let path = user_path(api::USER_APP_PASSWORD_BY_ID, name, Some(id));
        let response = self
            .quick
            .delete(self.url(&path))
            .header("Authorization", self.authorization())
            .call();
        self.answer(response).map_err(not_allowed).map(drop)
    }

    /// Makes another User the Owner; the signed-in Owner becomes an Admin.
    pub fn hand_over(&self, to: &str) -> Result<(), ClientError> {
        let response = self
            .quick
            .post(self.url(api::OWNER))
            .header("Authorization", self.authorization())
            .send_json(&HandOver {
                user: to.to_owned(),
            });
        self.answer(response).map_err(not_allowed).map(drop)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.url)
    }

    fn authorization(&self) -> String {
        format!("Bearer {}", self.secret.expose())
    }

    /// The response, if the Instance accepted the request.
    fn answer(
        &self,
        response: Result<Response<ureq::Body>, ureq::Error>,
    ) -> Result<Response<ureq::Body>, ClientError> {
        let mut response = response.map_err(|e| ClientError::Unreachable {
            url: self.url.clone(),
            why: self.why_unreachable(&e),
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        // An Instance says why it refuses; anything else is the wrong server.
        let refusal: Refusal = self.json(&mut response).map_err(|_| ClientError::Garbled {
            url: self.url.clone(),
            detail: format!("it answered {status}"),
        })?;
        Err(match status.as_u16() {
            401 => ClientError::NotSignedIn(refusal.error),
            403 => ClientError::WrongPassphrase(refusal.error),
            423 => ClientError::Locked(refusal.error),
            _ => match refusal.kind {
                Some(kind) => ClientError::RefusedFor {
                    why: refusal.error,
                    kind,
                },
                None => ClientError::Refused(refusal.error),
            },
        })
    }

    /// Why a request got no answer, in words that say what to check.
    fn why_unreachable(&self, error: &ureq::Error) -> String {
        match error {
            ureq::Error::HostNotFound => "no such host".to_owned(),
            ureq::Error::Io(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                "nothing is listening there; is the Instance running?".to_owned()
            }
            ureq::Error::Timeout(ureq::Timeout::Connect | ureq::Timeout::Resolve) => {
                format!("no connection within {} s", self.connect.as_secs())
            }
            ureq::Error::Timeout(_) => format!(
                "it did not answer within {} s; is it busy, or is something else at that URL?",
                self.answer.as_secs()
            ),
            ureq::Error::Tls(_) | ureq::Error::Rustls(_) => insecure(error),
            // What a server that does not speak TLS sends looks garbled.
            ureq::Error::Protocol(_) | ureq::Error::Io(_) if self.url.starts_with("https:") => {
                insecure(error)
            }
            ureq::Error::Protocol(_) => {
                format!("it does not answer in HTTP ({error}); is something else at that URL?")
            }
            _ => error.to_string(),
        }
    }

    fn json<T: DeserializeOwned>(
        &self,
        response: &mut Response<ureq::Body>,
    ) -> Result<T, ClientError> {
        response
            .body_mut()
            .read_json()
            .map_err(|e| ClientError::Garbled {
                url: self.url.clone(),
                detail: e.to_string(),
            })
    }
}

/// What a new Instance's Owner gives besides signing in (ADR 0014).
pub struct SetupDetails<'a> {
    /// The one-time Setup Code from the Instance's log.
    pub code: &'a str,
    /// The drive's Passphrase: a new one, unless it was made with
    /// `zenkumo init`.
    pub passphrase: &'a str,
    /// Keep the Passphrase so the Instance unlocks itself at every start.
    pub unlock_itself: bool,
}

/// Who signs in, and on which machine.
pub struct SignInDetails<'a> {
    pub user: &'a str,
    pub password: &'a str,
    /// What to call this machine on the User's list of Sign-ins.
    pub machine: &'a str,
}

impl SignInDetails<'_> {
    fn request(&self) -> SignInRequest {
        SignInRequest {
            user: self.user.to_owned(),
            password: self.password.to_owned(),
            machine: self.machine.to_owned(),
        }
    }
}

/// A 403 from signing in or changing a Password is a wrong Password, not a
/// wrong Passphrase.
fn wrong_password(e: ClientError) -> ClientError {
    match e {
        ClientError::WrongPassphrase(why) => ClientError::WrongPassword(why),
        e => e,
    }
}

/// Whether `host`, from a URL, is this machine.
fn on_this_machine(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Why a TLS connection failed, in words that say what to check.
fn insecure(error: &ureq::Error) -> String {
    format!(
        "no secure connection ({error}); is it served over HTTPS, with a certificate this machine trusts?"
    )
}

/// `text` made safe as one segment of a URL path.
/// `route` with its `{user}`, and its `{id}` if it has one, filled in.
fn user_path(route: &str, user: &str, id: Option<&str>) -> String {
    let path = route.replace("{user}", &percent_encode(user));
    match id {
        Some(id) => path.replace("{id}", &percent_encode(id)),
        None => path,
    }
}

/// A refusal of a request about Users: the asking User's Role doesn't
/// allow it.
fn not_allowed(e: ClientError) -> ClientError {
    match e {
        ClientError::WrongPassphrase(why) => ClientError::NotAllowed(why),
        other => other,
    }
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::{Duration, Instant};

    use zenkumo_core::SignInSecret;

    use super::{Client, ClientError};
    use crate::admin::{Admin, Done};

    /// Given a request line, how long to wait and the JSON to answer with,
    /// or `None` to never answer.
    type Answer = fn(&str) -> Option<(Duration, &'static str)>;

    /// A server on localhost that answers each request with `answer`.
    fn server(answer: Answer) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                thread::spawn(move || serve(&stream, answer));
            }
        });
        url
    }

    fn serve(mut stream: &TcpStream, answer: Answer) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                return;
            }
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            std::io::Read::read_exact(&mut reader, &mut vec![0; length]).unwrap();
            let Some((delay, body)) = answer(&request_line) else {
                thread::sleep(Duration::from_secs(60));
                return;
            };
            thread::sleep(delay);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    }

    const STATUS: &str = r#"{"replication_factor":2,"under_replicated_files":0,"last_scrub":null}"#;

    fn client(url: &str) -> Client {
        Client::with_timeouts(
            url,
            SignInSecret::new("secret"),
            false,
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .unwrap()
    }

    /// A server on localhost that answers each connection's first request
    /// with `STATUS`, keeping it alive, then closes it a moment later.
    fn server_that_drops_each_connection() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 2 {
                        line.clear();
                    }
                    write!(
                        &stream,
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{STATUS}",
                        STATUS.len()
                    )
                    .unwrap();
                    thread::sleep(Duration::from_millis(100));
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                });
            }
        });
        url
    }

    /// The Instance restarted, or the network went away and came back: a
    /// connection from before is dead, and the next request still gets
    /// through (#158).
    #[test]
    fn a_request_after_the_instance_dropped_the_connection_is_answered() {
        let url = server_that_drops_each_connection();
        let client = client(&url);
        client.status().unwrap();
        thread::sleep(Duration::from_millis(300));
        client.status().unwrap();
    }

    #[test]
    fn an_instance_that_never_answers_is_given_up_on() {
        let url = server(|_| None);
        let started = Instant::now();
        let error = client(&url).status().unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            error.to_string().contains("did not answer within 1 s"),
            "{error}"
        );
    }

    #[test]
    fn administration_on_an_instance_that_never_answers_is_given_up_on() {
        let url = server(|_| None);
        let started = Instant::now();
        let error = client(&url).admin(&Admin::Scrub).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(error, ClientError::Unreachable { .. }), "{error}");
    }

    #[test]
    fn administration_may_take_longer_than_a_quick_answer() {
        let url = server(|request| {
            Some(if request.contains("/api/admin") {
                (Duration::from_secs(2), r#"{"done":"changed"}"#)
            } else {
                (Duration::ZERO, STATUS)
            })
        });
        let done = client(&url).admin(&Admin::Scrub).unwrap();
        assert!(matches!(done, Done::Changed), "{done:?}");
    }

    #[test]
    fn only_an_instance_on_this_machine_may_be_reached_over_plain_http() {
        for (url, allowed) in [
            ("https://zenkumo.example.com", true),
            ("https://192.168.1.5:8443/", true),
            ("http://127.0.0.1:7878", true),
            ("http://127.8.9.10:7878", true),
            ("http://localhost:7878", true),
            ("http://LOCALHOST", true),
            ("http://[::1]:7878", true),
            ("http://192.168.1.5:7878", false),
            ("http://zenkumo.example.com", false),
            ("http://localhost.example.com", false),
            ("http://[fe80::1]:7878", false),
        ] {
            let checked = Client::check_url(url, false);
            assert_eq!(checked.is_ok(), allowed, "{url}: {checked:?}");
            if !allowed {
                assert!(
                    matches!(checked, Err(ClientError::PlainHttp { .. })),
                    "{url}"
                );
                assert!(Client::check_url(url, true).is_ok(), "{url}, allowed");
            }
        }
    }

    #[test]
    fn a_url_must_say_http_or_https_and_name_a_host() {
        for url in [
            "zenkumo.example.com",
            "127.0.0.1:7878",
            "ftp://zenkumo.example.com",
            "https://",
            "",
            "https://exa mple.com",
        ] {
            assert!(
                matches!(
                    Client::check_url(url, true),
                    Err(ClientError::BadUrl { .. })
                ),
                "{url}: {:?}",
                Client::check_url(url, true)
            );
        }
    }
}

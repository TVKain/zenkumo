//! A Device's side: reaching the Instance with its Device Token.

use serde::de::DeserializeOwned;
use ureq::Agent;
use ureq::http::Response;
use zenkumo_core::DeviceToken;

use crate::admin::{Admin, Done};
use crate::api::{self, AddDevice, AddedDevice, Devices, Refusal, Status, UnlockRequest};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The Instance answered, and said no.
    #[error("{0}")]
    Refused(String),
    #[error("cannot reach the Instance at {url}: {source}")]
    Unreachable { url: String, source: ureq::Error },
    #[error("the Instance at {url} gave an answer this Zenkumo does not understand: {detail}")]
    Garbled { url: String, detail: String },
}

/// A connection from this Device to the Instance at one URL.
pub struct Client {
    url: String,
    token: DeviceToken,
    agent: Agent,
}

impl Client {
    #[must_use]
    pub fn new(url: &str, token: DeviceToken) -> Client {
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        Client {
            url: url.trim_end_matches('/').to_owned(),
            token,
            agent,
        }
    }

    /// Unlocks the Instance with the Passphrase.
    pub fn unlock(&self, passphrase: &str) -> Result<(), ClientError> {
        let request = UnlockRequest {
            passphrase: passphrase.to_owned(),
        };
        let response = self
            .agent
            .post(self.url(api::UNLOCK))
            .header("Authorization", self.authorization())
            .send_json(&request);
        self.answer(response).map(drop)
    }

    /// The drive's health.
    pub fn status(&self) -> Result<Status, ClientError> {
        let response = self
            .agent
            .get(self.url(api::STATUS))
            .header("Authorization", self.authorization())
            .call();
        let mut response = self.answer(response)?;
        self.json(&mut response)
    }

    /// Runs an administration command on the Instance.
    pub fn admin(&self, admin: &Admin) -> Result<Done, ClientError> {
        let response = self
            .agent
            .post(self.url(api::ADMIN))
            .header("Authorization", self.authorization())
            .send_json(admin);
        let mut response = self.answer(response)?;
        self.json(&mut response)
    }

    /// Allows a new Device, returning its Device Token.
    pub fn add_device(&self, name: &str) -> Result<DeviceToken, ClientError> {
        let response = self
            .agent
            .post(self.url(api::DEVICES))
            .header("Authorization", self.authorization())
            .send_json(&AddDevice {
                name: name.to_owned(),
            });
        let mut response = self.answer(response)?;
        let added: AddedDevice = self.json(&mut response)?;
        Ok(DeviceToken::new(added.token))
    }

    /// The names of the Devices allowed to reach the Instance.
    pub fn devices(&self) -> Result<Vec<String>, ClientError> {
        let response = self
            .agent
            .get(self.url(api::DEVICES))
            .header("Authorization", self.authorization())
            .call();
        let mut response = self.answer(response)?;
        let devices: Devices = self.json(&mut response)?;
        Ok(devices.names)
    }

    /// Shuts out the Device called `name`.
    pub fn revoke_device(&self, name: &str) -> Result<(), ClientError> {
        let path = api::DEVICE.replace("{name}", &percent_encode(name));
        let response = self
            .agent
            .delete(self.url(&path))
            .header("Authorization", self.authorization())
            .call();
        self.answer(response).map(drop)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.url)
    }

    fn authorization(&self) -> String {
        format!("Bearer {}", self.token.expose())
    }

    /// The response, if the Instance accepted the request.
    fn answer(
        &self,
        response: Result<Response<ureq::Body>, ureq::Error>,
    ) -> Result<Response<ureq::Body>, ClientError> {
        let mut response = response.map_err(|source| ClientError::Unreachable {
            url: self.url.clone(),
            source,
        })?;
        if response.status().is_success() {
            return Ok(response);
        }
        let refusal: Refusal = self.json(&mut response)?;
        Err(ClientError::Refused(refusal.error))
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

/// `text` made safe as one segment of a URL path.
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

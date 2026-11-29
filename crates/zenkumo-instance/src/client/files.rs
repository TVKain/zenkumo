//! The Virtual Drive's folders and files, through the Instance's WebDAV
//! (`/dav/`), as the desktop app's Files page uses them (#140).

use std::io::{self, Read};
use std::time::SystemTime;

use ureq::http::{Method, Request, Response, StatusCode, header};
use ureq::{BodyReader, SendBody};
use xmltree::Element;

use super::{Client, ClientError, percent_encode};
use crate::api::Refusal;

/// Where the Instance serves the drive over WebDAV.
const DAV: &str = "/dav";

/// What a PROPFIND asks for: only what a folder's list shows.
const ASK: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<propfind xmlns="DAV:"><prop><resourcetype/><getcontentlength/><getlastmodified/></prop></propfind>"#;

/// Whether an entry is a folder or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Folder,
    File,
}

/// One thing in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its name in the folder, as the user gave it.
    pub name: String,
    pub kind: Kind,
    /// In bytes; 0 for a folder.
    pub size: u64,
    /// When a file was last Put, or a folder made.
    pub modified: SystemTime,
}

/// A file on the drive, read from its start as it comes from the Instance.
pub struct FileReader {
    size: u64,
    body: BodyReader<'static>,
}

impl FileReader {
    /// The file's whole size in bytes, known before any of it is read.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }
}

impl std::fmt::Debug for FileReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileReader")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Read for FileReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.body.read(buf)
    }
}

impl Client {
    /// Starts reading the file at `path`, such as `/Photos/beach.jpg`.
    /// The Instance has answered when this returns; the bytes stream as
    /// they are read.
    pub fn read(&self, path: &str) -> Result<FileReader, ClientError> {
        let request = Request::get(self.dav_url(path, false))
            .header("Authorization", self.authorization())
            .body(())
            .map_err(|_| ClientError::BadUrl {
                url: self.url.clone(),
            })?;
        let response = self.dav_answer(self.quick.run(request), path)?;
        let size = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| self.garbled(format!("no Content-Length for {path}")))?;
        Ok(FileReader {
            size,
            body: response.into_body().into_reader(),
        })
    }

    /// Writes `size` bytes from `body` as the file at `path`, replacing any
    /// file there once the whole of it has arrived. Should `body` fail
    /// partway, the upload is cut off and the drive is left as it was.
    pub fn write(
        &self,
        path: &str,
        body: impl Read + Send + 'static,
        size: u64,
    ) -> Result<(), ClientError> {
        let request = Request::put(self.dav_url(path, false))
            .header("Authorization", self.authorization())
            .header(header::CONTENT_LENGTH, size)
            .body(SendBody::from_owned_reader(body))
            .map_err(|_| ClientError::BadUrl {
                url: self.url.clone(),
            })?;
        // Storing the last Chunk may take a while once the bytes are sent.
        self.dav_answer(self.patient.run(request), path)?;
        Ok(())
    }

    /// Makes the folder at `path`; the folder it is in must be there.
    pub fn make_folder(&self, path: &str) -> Result<(), ClientError> {
        let mkcol = Method::from_bytes(b"MKCOL").map_err(|e| self.garbled(e.to_string()))?;
        let request = Request::builder()
            .method(mkcol)
            .uri(self.dav_url(path, true))
            .header("Authorization", self.authorization())
            .body(())
            .map_err(|_| ClientError::BadUrl {
                url: self.url.clone(),
            })?;
        match self.quick.run(request) {
            Ok(r) if r.status() == StatusCode::METHOD_NOT_ALLOWED => {
                Err(ClientError::AlreadyThere(path.to_owned()))
            }
            answer => self.dav_answer(answer, path).map(drop),
        }
    }

    /// Deletes the file at `path`, or the folder and all that is in it.
    pub fn delete(&self, path: &str) -> Result<(), ClientError> {
        let request = Request::delete(self.dav_url(path, false))
            .header("Authorization", self.authorization())
            .body(())
            .map_err(|_| ClientError::BadUrl {
                url: self.url.clone(),
            })?;
        self.dav_answer(self.patient.run(request), path)?;
        Ok(())
    }

    /// Moves the file or folder at `from` to `to`, which renames it when
    /// both are in one folder. Something already at `to` is replaced when
    /// `replace` is set, and otherwise refused.
    pub fn move_to(&self, from: &str, to: &str, replace: bool) -> Result<(), ClientError> {
        let mv = Method::from_bytes(b"MOVE").map_err(|e| self.garbled(e.to_string()))?;
        let request = Request::builder()
            .method(mv)
            .uri(self.dav_url(from, false))
            .header("Authorization", self.authorization())
            .header("Destination", self.dav_url(to, false))
            .header("Overwrite", if replace { "T" } else { "F" })
            .body(())
            .map_err(|_| ClientError::BadUrl {
                url: self.url.clone(),
            })?;
        match self.patient.run(request) {
            Ok(r) if r.status() == StatusCode::PRECONDITION_FAILED => {
                Err(ClientError::AlreadyThere(to.to_owned()))
            }
            answer => self.dav_answer(answer, from).map(drop),
        }
    }

    /// What is in the folder at `folder`, such as `/` or `/Photos`, in no
    /// particular order.
    pub fn list(&self, folder: &str) -> Result<Vec<Entry>, ClientError> {
        let propfind = Method::from_bytes(b"PROPFIND").map_err(|e| self.garbled(e.to_string()))?;
        let request = Request::builder()
            .method(propfind)
            .uri(self.dav_url(folder, true))
            .header("Authorization", self.authorization())
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(ASK)
            .map_err(|_| ClientError::BadUrl {
                url: self.url.clone(),
            })?;
        let response = self.dav_answer(self.quick.run(request), folder)?;
        let status = response.status();
        if status != StatusCode::MULTI_STATUS {
            return Err(self.garbled(format!("it answered {status} to a listing")));
        }
        let xml = Element::parse(response.into_body().into_reader())
            .map_err(|e| self.garbled(format!("its listing is not XML: {e}")))?;
        let here = segments(folder);
        let mut entries = Vec::new();
        for response in children(&xml, "response") {
            let href =
                text(response, "href").ok_or_else(|| self.garbled("a listing without href"))?;
            let path =
                decode(&href).ok_or_else(|| self.garbled(format!("a listing with href {href}")))?;
            let mut path = segments(path.strip_prefix(DAV).unwrap_or(&path));
            // The folder itself is listed too.
            if path == here {
                continue;
            }
            let Some(name) = path.pop() else { continue };
            entries.push(self.entry(name, response)?);
        }
        Ok(entries)
    }

    fn entry(&self, name: String, response: &Element) -> Result<Entry, ClientError> {
        let props: Vec<&Element> = children(response, "propstat")
            .filter_map(|propstat| propstat.get_child("prop"))
            .collect();
        let prop = |name: &str| props.iter().find_map(|p| p.get_child(name));
        let kind = if prop("resourcetype").is_some_and(|r| r.get_child("collection").is_some()) {
            Kind::Folder
        } else {
            Kind::File
        };
        let size = match kind {
            Kind::Folder => 0,
            Kind::File => prop("getcontentlength")
                .and_then(Element::get_text)
                .and_then(|t| t.trim().parse().ok())
                .ok_or_else(|| self.garbled(format!("no size for {name}")))?,
        };
        let modified = prop("getlastmodified")
            .and_then(Element::get_text)
            .and_then(|t| httpdate::parse_http_date(t.trim()).ok())
            .ok_or_else(|| self.garbled(format!("no modified time for {name}")))?;
        Ok(Entry {
            name,
            kind,
            size,
            modified,
        })
    }

    /// The URL of `path` on the drive, ending in `/` for a folder.
    fn dav_url(&self, path: &str, folder: bool) -> String {
        let mut url = self.url(DAV);
        for segment in segments(path) {
            url.push('/');
            url.push_str(&percent_encode(&segment));
        }
        if folder || url.ends_with(DAV) {
            url.push('/');
        }
        url
    }

    /// The response, if the Instance did what was asked of `path`.
    fn dav_answer(
        &self,
        response: Result<Response<ureq::Body>, ureq::Error>,
        path: &str,
    ) -> Result<Response<ureq::Body>, ClientError> {
        let mut response = response.map_err(|e| ClientError::Unreachable {
            url: self.url.clone(),
            why: self.why_unreachable(&e),
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status == StatusCode::NOT_FOUND {
            return Err(ClientError::NotFound(path.to_owned()));
        }
        if status == StatusCode::INSUFFICIENT_STORAGE {
            return Err(ClientError::NoRoom);
        }
        // The Instance says why when it refuses the Device or is locked;
        // WebDAV's own refusals are a status alone.
        let mut body = String::new();
        let _ = response
            .body_mut()
            .as_reader()
            .take(64 * 1024)
            .read_to_string(&mut body);
        let why = serde_json::from_str::<Refusal>(&body).map_or_else(
            |_| format!("the Instance answered {status} for {path}"),
            |r| r.error,
        );
        Err(match status.as_u16() {
            401 => ClientError::UnknownDeviceToken(why),
            423 => ClientError::Locked(why),
            _ => ClientError::Refused(why),
        })
    }

    fn garbled(&self, detail: impl Into<String>) -> ClientError {
        ClientError::Garbled {
            url: self.url.clone(),
            detail: detail.into(),
        }
    }
}

/// A drive path's names, without empty ones: `/a//b/` is `[a, b]`.
fn segments(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn children<'a>(element: &'a Element, name: &'a str) -> impl Iterator<Item = &'a Element> {
    element
        .children
        .iter()
        .filter_map(|node| node.as_element())
        .filter(move |e| e.name == name)
}

fn text(element: &Element, name: &str) -> Option<String> {
    Some(element.get_child(name)?.get_text()?.trim().to_owned())
}

/// A URL path with its `%XX` escapes undone, if they make UTF-8.
fn decode(href: &str) -> Option<String> {
    // An href may be a whole URL; only its path matters.
    let path = match href.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
        None => href,
    };
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        if b == b'%' && tail.len() >= 2 {
            let hex = std::str::from_utf8(&tail[..2]).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(b);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

//! Arrayent read-only protocol. Credentials, tokens and raw responses never
//! leave this module. A single poller owns the session.
use chrono::{DateTime, Utc};
use md5::{Digest, Md5};
use reqwest::{Client, StatusCode, header::RETRY_AFTER};
use roxmltree::{Document, Node, ParsingOptions};
use serde::Deserialize;
use std::{
    collections::{BTreeSet, HashMap},
    time::Duration,
};

const MAX_BODY: usize = 256 * 1024;
const AUTH: &str = "687886-679716122";
pub(super) const BASE: &str = "https://sal-emea-p01-api.arrayent.com";
const SESSION_PATH: &str = "/acc/applications/SalusService/sessions";
const READ_PREFIX: &str = "/zdk/services/zamapi/";
const DISCOVER: &str = "getDeviceList";
const ATTRIBUTES: &str = "getDeviceAttributesWithValues";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub kind: &'static str,
    pub retry_after: Option<Duration>,
}
impl Failure {
    pub fn new(kind: &'static str) -> Self {
        Self {
            kind,
            retry_after: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    #[serde(deserialize_with = "numeric_user_id")]
    user_id: u64,
    security_token: String,
}

fn numeric_user_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .ok_or_else(|| serde::de::Error::custom("invalid user ID"))
}

pub(super) fn password_hash(password: &str) -> String {
    format!("{:x}", Md5::digest(password.as_bytes()))
}
fn session(body: &str) -> Result<Session, Failure> {
    let s: Session =
        serde_json::from_str(body).map_err(|_| Failure::new("invalid_auth_response"))?;
    if s.user_id == 0 || s.security_token.trim().is_empty() || s.security_token.len() > 4096 {
        return Err(Failure::new("invalid_auth_response"));
    }
    Ok(s)
}
fn xml(body: &str) -> Result<Document<'_>, Failure> {
    Document::parse_with_options(
        body,
        ParsingOptions {
            nodes_limit: 12000,
            ..Default::default()
        },
    )
    .map_err(|_| Failure::new("invalid_xml"))
}
fn local(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name().eq_ignore_ascii_case(name)
}
fn field<'a, 'input: 'a>(node: Node<'a, 'input>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|n| local(*n, name))
        .and_then(|n| n.text())
        .or_else(|| {
            node.attributes()
                .find(|a| a.name().eq_ignore_ascii_case(name))
                .map(|a| a.value())
        })
        .map(str::trim)
}
fn failure_code(body: &str) -> Option<u64> {
    if body.trim_start().starts_with('{') {
        let j: serde_json::Value = serde_json::from_str(body).ok()?;
        return [&j, &j["error"], &j["requestFault"]]
            .into_iter()
            .find_map(|value| {
                ["errorCode", "code", "error_code"]
                    .into_iter()
                    .find_map(|k| {
                        value[k]
                            .as_u64()
                            .or_else(|| value[k].as_str()?.parse().ok())
                    })
            });
    }
    // Ordinary attribute XML is parsed just once by the attributes decoder.
    if !body.contains("errorCode") && !body.contains("errorcode") {
        return None;
    }
    let d = xml(body).ok()?;
    if !d
        .descendants()
        .any(|n| local(n, "requestFault") || local(n, "Fault"))
    {
        return None;
    }
    d.descendants()
        .find(|n| local(*n, "errorCode"))?
        .text()?
        .trim()
        .parse()
        .ok()
}
fn devices(body: &str) -> Result<u64, Failure> {
    let doc = xml(body)?;
    let mut compatible = BTreeSet::new();
    // The collection can use arbitrary wrappers; find sibling devId/typeId.
    for node in doc.descendants().filter(Node::is_element) {
        if let Some(id) = field(node, "devId").and_then(|v| v.parse::<u64>().ok())
            && id > 0
            && field(node, "typeId") == Some("1")
        {
            compatible.insert(id);
        }
    }
    match compatible.len() {
        0 => Err(Failure::new("no_compatible_device")),
        1 => Ok(*compatible.first().unwrap()),
        _ => Err(Failure::new("multiple_devices_configure_id")),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Attribute {
    pub value: String,
    pub updated: Option<DateTime<Utc>>,
}
pub(super) type Attributes = HashMap<String, Attribute>;
const RELEVANT: &[&str] = &[
    "A84", "A85", "A87", "A88", "A89", "A90", "A86", "A00", "A01", "A02", "A03", "A04", "A05",
    "A06", "S09", "S10", "S11", "S12", "online",
];

pub(super) fn attributes(body: &str) -> Result<Attributes, Failure> {
    let doc = xml(body)?;
    let mut result = Attributes::new();
    let mut duplicates = BTreeSet::new();
    for node in doc.descendants().filter(Node::is_element) {
        let pair = field(node, "name")
            .zip(field(node, "value"))
            .or_else(|| field(node, "attrName").zip(field(node, "attrValue")))
            .or_else(|| {
                let name = node.tag_name().name();
                if RELEVANT.contains(&name) {
                    field(node, "value")
                        .or_else(|| node.text().map(str::trim))
                        .map(|v| (name, v))
                } else {
                    None
                }
            });
        let Some((name, value)) = pair else { continue };
        let name = if name.eq_ignore_ascii_case("online") {
            "online"
        } else {
            name
        };
        if !RELEVANT.contains(&name) {
            continue;
        }
        let updated = field(node, "updTime")
            .and_then(|v| v.parse::<i64>().ok())
            .and_then(DateTime::from_timestamp_millis);
        let attr = Attribute {
            value: value.to_owned(),
            updated,
        };
        if let Some(old) = result.get(name) {
            if old != &attr {
                duplicates.insert(name.to_owned());
            }
        } else {
            result.insert(name.to_owned(), attr);
        }
    }
    for name in duplicates {
        result.remove(&name);
    }
    if !["A84", "A85", "A87", "A88"]
        .iter()
        .any(|key| result.contains_key(*key))
    {
        return Err(Failure::new("missing_thermostat_attributes"));
    }
    Ok(result)
}

fn retry_after(
    value: Option<&reqwest::header::HeaderValue>,
    now: DateTime<Utc>,
) -> Option<Duration> {
    let s = value?.to_str().ok()?.trim();
    if let Ok(seconds) = s.parse::<u64>() {
        return Some(Duration::from_secs(seconds.min(86400 * 7)));
    }
    let date = DateTime::parse_from_rfc2822(s).ok()?.with_timezone(&Utc);
    Some(Duration::from_secs(
        (date - now).num_seconds().clamp(0, 86400 * 7) as u64,
    ))
}

pub(super) struct Cloud {
    http: Client,
    base: String,
    username: String,
    password_hash: String,
    device: Option<u64>,
    session: Option<Session>,
}
impl Cloud {
    pub fn new(
        base: &str,
        username: String,
        password: String,
        device: Option<u64>,
        timeout: Duration,
        connect: Duration,
    ) -> Result<Self, Failure> {
        let http = Client::builder()
            .timeout(timeout)
            .connect_timeout(connect)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Failure::new("client_configuration_error"))?;
        Ok(Self {
            http,
            base: base.into(),
            username,
            password_hash: password_hash(&password),
            device,
            session: None,
        })
    }
    async fn response(request: reqwest::RequestBuilder) -> Result<String, Failure> {
        let mut response = request.send().await.map_err(|e| {
            Failure::new(if e.is_timeout() {
                "request_timeout"
            } else {
                "connection_failure"
            })
        })?;
        let status = response.status();
        let retry = retry_after(response.headers().get(RETRY_AFTER), Utc::now());
        if status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::SERVICE_UNAVAILABLE && retry.is_some()
        {
            return Err(Failure {
                kind: "rate_limited",
                retry_after: retry,
            });
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BODY as u64)
        {
            return Err(Failure::new("response_too_large"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| {
            Failure::new(if e.is_timeout() {
                "request_timeout"
            } else {
                "connection_failure"
            })
        })? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(Failure::new("response_too_large"));
            }
            body.extend_from_slice(&chunk);
        }
        let body =
            String::from_utf8(body).map_err(|_| Failure::new("invalid_response_encoding"))?;
        match failure_code(&body) {
            Some(106) => return Err(Failure::new("invalid_session")),
            Some(101) => return Err(Failure::new("invalid_credentials")),
            Some(0) | None => {}
            Some(_) => return Err(Failure::new("provider_fault")),
        }
        if !status.is_success() {
            return Err(Failure::new(
                if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED {
                    "authentication_rejected"
                } else {
                    "http_error"
                },
            ));
        }
        Ok(body)
    }
    async fn authenticate(&mut self) -> Result<(), Failure> {
        let body = Self::response(
            self.http
                .post(format!("{}{}", self.base, SESSION_PATH))
                .header("Authorization", AUTH)
                .json(&serde_json::json!({"username":self.username,"password":self.password_hash})),
        )
        .await?;
        self.session = Some(session(&body)?);
        Ok(())
    }
    fn read_request(
        &self,
        endpoint: &str,
        s: &Session,
        key: &str,
        id: u64,
    ) -> Result<reqwest::RequestBuilder, Failure> {
        let mut url = reqwest::Url::parse(&format!("{}{}{}", self.base, READ_PREFIX, endpoint))
            .map_err(|_| Failure::new("client_configuration_error"))?;
        url.query_pairs_mut()
            .append_pair("secToken", &s.security_token)
            .append_pair(key, &id.to_string());
        Ok(self.http.get(url))
    }
    async fn once(&mut self) -> Result<Attributes, Failure> {
        if self.session.is_none() {
            self.authenticate().await?;
        }
        let s = self
            .session
            .as_ref()
            .ok_or(Failure::new("invalid_session"))?;
        if self.device.is_none() {
            let body = Self::response(self.read_request(DISCOVER, s, "userId", s.user_id)?).await?;
            self.device = Some(devices(&body)?);
        }
        let id = self.device.ok_or(Failure::new("no_compatible_device"))?;
        let body = Self::response(self.read_request(ATTRIBUTES, s, "devId", id)?).await?;
        attributes(&body)
    }
    pub async fn read(&mut self) -> Result<Attributes, Failure> {
        match self.once().await {
            Err(e) if e.kind == "invalid_session" => {
                self.session = None;
                let retry = self.once().await;
                if retry.as_ref().is_err_and(|e| e.kind == "invalid_session") {
                    self.session = None;
                }
                retry
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests;

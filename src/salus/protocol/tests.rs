use super::*;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

const READ_XML: &str = r#"<s:getDeviceAttributesWithValuesResponse xmlns:s="urn:fixture"><s:attributes><s:item><s:name>A84</s:name><s:displayName>Room &amp; temperature</s:displayName><s:value>2000</s:value><s:updTime>1796665243388</s:updTime></s:item><s:attribute name="A85" value="1900" updTime="1796665243388"/><s:item><s:name>A87</s:name><s:value>1</s:value></s:item><s:online>true</s:online><s:item><s:name>A00</s:name><s:value>1&lt;A05NA0;0A0=0A0A0C0FN?0</s:value></s:item><s:attribute name="irrelevant" value="secret-ignored"/></s:attributes></s:getDeviceAttributesWithValuesResponse>"#;
const DEVICE_XML: &str = r#"<x:getDeviceListResponse xmlns:x="urn:fixture"><x:devList><x:devId>42</x:devId><x:devName>Fixture &amp; thermostat</x:devName><x:typeId>1</x:typeId></x:devList></x:getDeviceListResponse>"#;
const FAULT: &str = "<requestFault><errorCode>106</errorCode><errorMsg>Invalid security token.</errorMsg></requestFault>";

#[test]
fn hashing_authentication_and_fault_parsing() {
    assert_eq!(
        password_hash("password"),
        "5f4dcc3b5aa765d61d8327deb882cf99"
    );
    assert_eq!(password_hash(""), "d41d8cd98f00b204e9800998ecf8427e");
    for body in [
        r#"{"userId":42,"securityToken":"fixture-token"}"#,
        r#"{"userId":"42","securityToken":"fixture-token"}"#,
    ] {
        let s = session(body).unwrap();
        assert_eq!(s.user_id, 42);
        assert_eq!(s.security_token, "fixture-token");
    }
    assert!(session(r#"{"userId":0,"securityToken":""}"#).is_err());
    assert_eq!(failure_code(FAULT), Some(106));
    assert_eq!(failure_code(r#"{"errorCode":101}"#), Some(101));
    assert_eq!(failure_code(r#"{"error":{"code":"101"}}"#), Some(101));
    assert_eq!(failure_code(READ_XML), None);
}
#[test]
fn discovery_requires_unique_compatible_device() {
    assert_eq!(devices(DEVICE_XML).unwrap(), 42);
    assert_eq!(
        devices("<response><devList><devId>4</devId><typeId>2</typeId></devList></response>")
            .unwrap_err()
            .kind,
        "no_compatible_device"
    );
    assert_eq!(
        devices(
            "<response><devList devId='4' typeId='1'/><devList devId='5' typeId='1'/></response>"
        )
        .unwrap_err()
        .kind,
        "multiple_devices_configure_id"
    );
    assert_eq!(
        devices(
            "<response><devList devId='4' typeId='1'/><devList devId='5' typeId='2'/></response>"
        )
        .unwrap(),
        4
    );
}
#[test]
fn namespaced_escaped_and_malformed_xml_attributes() {
    let a = attributes(READ_XML).unwrap();
    assert_eq!(a["A84"].value, "2000");
    assert_eq!(a["A84"].updated.unwrap().timestamp_millis(), 1796665243388);
    assert_eq!(a["A85"].value, "1900");
    assert_eq!(a["online"].value, "true");
    assert!(a["A87"].updated.is_none());
    assert!(a["A00"].value.contains('<'));
    assert!(!a.contains_key("irrelevant"));
    assert_eq!(attributes("<broken").unwrap_err().kind, "invalid_xml");
    assert_eq!(
        attributes("<response><name>nothing</name><value>0</value></response>")
            .unwrap_err()
            .kind,
        "missing_thermostat_attributes"
    );
    let a=attributes("<response><attribute name='A84' value='2000'/><attribute name='A84' value='2100'/><attribute name='A87' value='0' updTime='bad'/></response>").unwrap();
    assert!(!a.contains_key("A84"));
    assert!(a["A87"].updated.is_none());
    assert!(
        attributes(
            "<!DOCTYPE x [<!ENTITY danger SYSTEM 'file:///etc/passwd'>]><x><A84>&danger;</A84></x>"
        )
        .is_err()
    );
}

#[derive(Clone, Default)]
struct Counts {
    auth: Arc<AtomicUsize>,
    discovery: Arc<AtomicUsize>,
    reads: Arc<AtomicUsize>,
}
#[derive(Clone)]
struct Mock {
    counts: Counts,
    scenario: &'static str,
}
async fn auth(
    State(m): State<Mock>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let n = m.counts.auth.fetch_add(1, Ordering::SeqCst) + 1;
    assert_eq!(headers.get("authorization").unwrap(), AUTH);
    assert_eq!(body["username"], "fixture-user");
    assert_eq!(body["password"], password_hash("fixture-password"));
    if m.scenario == "credentials" {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"errorCode":101})),
        )
            .into_response();
    }
    Json(serde_json::json!({"userId":42,"securityToken":format!("token-{n}+&")})).into_response()
}
async fn discover(State(m): State<Mock>, Query(query): Query<HashMap<String, String>>) -> Response {
    m.counts.discovery.fetch_add(1, Ordering::SeqCst);
    assert_eq!(query["userId"], "42");
    assert!(query["secToken"].starts_with("token-"));
    if m.scenario == "discover_renew" && query["secToken"] == "token-1+&" {
        return FAULT.into_response();
    }
    DEVICE_XML.into_response()
}
async fn read(State(m): State<Mock>, Query(query): Query<HashMap<String, String>>) -> Response {
    let n = m.counts.reads.fetch_add(1, Ordering::SeqCst) + 1;
    assert_eq!(query["devId"], "42");
    assert!(query["secToken"].ends_with("+&"));
    match m.scenario {
        "renew" if n == 2 => FAULT.into_response(),
        "always_invalid" => FAULT.into_response(),
        "rate_limit" => (
            StatusCode::TOO_MANY_REQUESTS,
            [(RETRY_AFTER, "90")],
            "rate limit",
        )
            .into_response(),
        "timeout" => {
            tokio::time::sleep(Duration::from_millis(200)).await;
            READ_XML.into_response()
        }
        _ => READ_XML.into_response(),
    }
}
async fn mock(scenario: &'static str) -> (String, Counts, tokio::task::JoinHandle<()>) {
    let counts = Counts::default();
    let router = Router::new()
        .route(SESSION_PATH, post(auth))
        .route("/zdk/services/zamapi/getDeviceList", get(discover))
        .route(
            "/zdk/services/zamapi/getDeviceAttributesWithValues",
            get(read),
        )
        .with_state(Mock {
            counts: counts.clone(),
            scenario,
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (base, counts, task)
}
fn client(base: &str, device: Option<u64>, timeout: Duration) -> Cloud {
    Cloud::new(
        base,
        "fixture-user".into(),
        "fixture-password".into(),
        device,
        timeout,
        timeout,
    )
    .unwrap()
}
fn counts(c: &Counts) -> (usize, usize, usize) {
    (
        c.auth.load(Ordering::SeqCst),
        c.discovery.load(Ordering::SeqCst),
        c.reads.load(Ordering::SeqCst),
    )
}
#[tokio::test]
async fn session_reused_discovery_cached_and_invalid_token_retried_once() {
    let (base, c, task) = mock("renew").await;
    let mut cloud = client(&base, None, Duration::from_secs(1));
    cloud.read().await.unwrap();
    assert_eq!(counts(&c), (1, 1, 1));
    cloud.read().await.unwrap();
    assert_eq!(counts(&c), (2, 1, 3));
    cloud.read().await.unwrap();
    assert_eq!(counts(&c), (2, 1, 4));
    task.abort();
}
#[tokio::test]
async fn invalid_token_during_discovery_and_retry_limit() {
    let (base, c, task) = mock("discover_renew").await;
    let mut cloud = client(&base, None, Duration::from_secs(1));
    cloud.read().await.unwrap();
    assert_eq!(counts(&c), (2, 2, 1));
    task.abort();
    let (base, c, task) = mock("always_invalid").await;
    let mut cloud = client(&base, Some(42), Duration::from_secs(1));
    assert_eq!(cloud.read().await.unwrap_err().kind, "invalid_session");
    assert_eq!(counts(&c), (2, 0, 2));
    assert!(cloud.session.is_none());
    task.abort();
}
#[tokio::test]
async fn credentials_rate_limit_timeout_and_explicit_device() {
    let (base, c, task) = mock("credentials").await;
    let mut cloud = client(&base, Some(42), Duration::from_secs(1));
    assert_eq!(cloud.read().await.unwrap_err().kind, "invalid_credentials");
    assert_eq!(counts(&c), (1, 0, 0));
    task.abort();
    let (base, c, task) = mock("rate_limit").await;
    let mut cloud = client(&base, Some(42), Duration::from_secs(1));
    let error = cloud.read().await.unwrap_err();
    assert_eq!(error.kind, "rate_limited");
    assert_eq!(error.retry_after, Some(Duration::from_secs(90)));
    assert_eq!(counts(&c), (1, 0, 1));
    task.abort();
    let (base, c, task) = mock("timeout").await;
    let mut cloud = client(&base, Some(42), Duration::from_millis(60));
    assert_eq!(cloud.read().await.unwrap_err().kind, "request_timeout");
    assert_eq!(counts(&c), (1, 0, 1));
    task.abort();
}
#[test]
fn http_date_retry_after_is_respected() {
    let now = "2026-12-07T10:00:00Z".parse::<DateTime<Utc>>().unwrap();
    let value = reqwest::header::HeaderValue::from_static("Mon, 07 Dec 2026 10:02:00 GMT");
    assert_eq!(
        retry_after(Some(&value), now),
        Some(Duration::from_secs(120))
    );
}

use super::*;
use crate::http::Request;
use std::{io::Read, path::PathBuf};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{Foundation::ERROR_NOT_FOUND, Security::Credentials::*},
};
const MAX: usize = 256 * 1024;
pub(super) fn cache() -> Answer {
    parse(&local("qweather-cache.json")?["current"])
}
fn local(file_name: &str) -> Result<Value, Fault> {
    let roots = [
        std::env::var_os("APPDATA").map(PathBuf::from),
        std::env::var_os("USERPROFILE").map(|v| PathBuf::from(v).join("AppData/Roaming")),
    ];
    for root in roots
        .into_iter()
        .flatten()
        .filter(|p| p.is_absolute() && !p.to_string_lossy().starts_with(r"\\"))
    {
        let Ok(file) = std::fs::File::open(root.join("Daozai").join(file_name)) else {
            continue;
        };
        let mut bytes = vec![];
        file.take((MAX + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| Fault::Offline)?;
        if bytes.len() > MAX {
            return Err(Fault::Invalid);
        }
        return serde_json::from_slice(&bytes).map_err(|_| Fault::Invalid);
    }
    Err(Fault::Offline)
}
// All weather secrets stay bound to their original QWeather endpoint.
fn endpoint(name: &str) -> Option<(String, String)> {
    let mut pieces = name.trim().split('/');
    let host = pieces.next()?.to_ascii_lowercase();
    let prefix = host.strip_suffix(".qweatherapi.com")?;
    if !(1..=2).contains(&prefix.split('.').count())
        || !prefix.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    let lat: f64 = pieces.next()?.parse().ok()?;
    let lon: f64 = pieces.next()?.parse().ok()?;
    if pieces.next().is_some() || !(-90.0..=90.).contains(&lat) || !(-180.0..=180.).contains(&lon) {
        return None;
    }
    Some((
        host,
        format!("/weather/v1/current/{lat:.2}/{lon:.2}?lang=zh"),
    ))
}
struct Login {
    host: String,
    path: String,
    header: Vec<u16>,
}
impl Drop for Login {
    fn drop(&mut self) {
        for c in &mut self.header {
            unsafe { std::ptr::write_volatile(c, 0) }
        }
    }
}
const INDEPENDENT: PCWSTR = w!("LiliDesktop/QWeather");

// Only a confirmed missing credential permits checking the legacy source.
fn credential_error(code: windows::core::HRESULT) -> Result<Option<Login>, Fault> {
    if code == ERROR_NOT_FOUND.to_hresult() {
        Ok(None)
    } else {
        Err(Fault::Setup)
    }
}
fn login(target: PCWSTR, route: Option<(String, String)>) -> Result<Option<Login>, Fault> {
    let mut ptr = std::ptr::null_mut();
    unsafe {
        if let Err(e) = CredReadW(target, CRED_TYPE_GENERIC, 0, &mut ptr) {
            return credential_error(e.code());
        }
        let result = (|| {
            let c = ptr.as_ref()?;
            if c.UserName.is_null()
                || c.CredentialBlob.is_null()
                || !(2..=1024).contains(&c.CredentialBlobSize)
                || c.CredentialBlobSize % 2 != 0
            {
                return None;
            }
            let (host, path) = match route {
                Some(route) => route,
                None => endpoint(&c.UserName.to_string().ok()?)?,
            };
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            if !bytes
                .chunks_exact(2)
                .all(|p| p[1] == 0 && p[0].is_ascii_graphic())
            {
                return None;
            }
            let mut header = Vec::with_capacity(bytes.len() / 2 + 64);
            header.extend("X-QW-Api-Key: ".encode_utf16());
            header.extend(bytes.chunks_exact(2).map(|p| p[0] as u16));
            header.extend("\r\n".encode_utf16());
            Some(Login { host, path, header })
        })();
        CredFree(ptr.cast());
        result.map(Some).ok_or(Fault::Setup)
    }
}
fn daozai_route(config: &Value) -> Option<(String, String, String)> {
    if !config["provider"]
        .as_str()?
        .eq_ignore_ascii_case("qweather")
    {
        return None;
    }
    let host = config["host"].as_str()?;
    let slot = config["credential"].as_str()?;
    let suffix = slot.strip_prefix(host)?.strip_prefix('-')?;
    if !(1..=64).contains(&suffix.len()) || !suffix.bytes().all(|v| v.is_ascii_hexdigit()) {
        return None;
    }
    let pos = &config["location"]["position"];
    let (host, path) = endpoint(&format!(
        "{host}/{}/{}",
        pos["lat"].as_f64()?,
        pos["lon"].as_f64()?
    ))?;
    Some((
        format!("{slot}.Daozai.Weather.QWeather"),
        host,
        format!("{path}&localTime=true"),
    ))
}
fn fresh_cache(cache: &Value, config: Option<&Value>, t: i64) -> Option<Reading> {
    if let Some(c) = config {
        if c["host"] != cache["host"]
            || ["lat", "lon"]
                .iter()
                .any(|k| c["location"]["position"][*k] != cache["location"]["position"][*k])
        {
            return None;
        }
    }
    parse(&cache["current"]).ok().filter(|r| r.fresh(t))
}
fn matching_cache(cfg: Option<&Value>) -> Answer {
    fresh_cache(&local("qweather-cache.json")?, cfg, now()).ok_or(Fault::Expired)
}
fn auto_source(
    independent: Result<Option<Login>, Fault>,
    query: impl FnOnce(Login) -> Answer,
    legacy: impl FnOnce() -> Answer,
) -> Answer {
    match independent? {
        Some(mut auth) => {
            auth.path.push_str("&localTime=true");
            query(auth)
        }
        None => legacy(),
    }
}
pub(super) fn automatic_cache() -> Answer {
    // Network polling is suspended. Never substitute another city's cache.
    auto_source(
        login(INDEPENDENT, None),
        |_| Err(Fault::Expired),
        || matching_cache(local("weather-provider.json").ok().as_ref()),
    )
}
pub(super) fn automatic(stop: &AtomicBool) -> Answer {
    if stop.load(Ordering::Acquire) {
        return Err(Fault::Offline);
    }
    auto_source(
        login(INDEPENDENT, None),
        |auth| fetch(auth, stop),
        || legacy_automatic(stop),
    )
}
fn legacy_automatic(stop: &AtomicBool) -> Answer {
    let cfg = local("weather-provider.json").ok();
    if let Ok(r) = matching_cache(cfg.as_ref()) {
        return Ok(r);
    }
    if stop.load(Ordering::Acquire) {
        return Err(Fault::Offline);
    }
    let (slot, host, path) = cfg.as_ref().and_then(daozai_route).ok_or(Fault::Setup)?;
    let slot = HSTRING::from(slot);
    let auth = login(PCWSTR(slot.as_ptr()), Some((host, path)))?.ok_or(Fault::Setup)?;
    fetch(auth, stop)
}
pub(super) fn direct(stop: &AtomicBool) -> Answer {
    if stop.load(Ordering::Acquire) {
        return Err(Fault::Offline);
    }
    fetch(login(INDEPENDENT, None)?.ok_or(Fault::Setup)?, stop)
}
fn fetch(auth: Login, stop: &AtomicBool) -> Answer {
    let request = Request::new(&auth.host, 443, &auth.path, None).map_err(|_| Fault::Offline)?;
    request.gzip().map_err(|_| Fault::Offline)?;
    if stop.load(Ordering::Acquire) {
        return Err(Fault::Offline);
    }
    let code = request
        .send(Some(&auth.header))
        .map_err(|_| Fault::Offline)?;
    drop(auth);
    match code {
        200 => {}
        401 | 403 => return Err(Fault::Auth),
        402 | 429 => return Err(Fault::Limit),
        400 | 404 => return Err(Fault::Setup),
        _ => return Err(Fault::Offline),
    }
    let bytes = request.body(MAX, stop).ok_or(Fault::Offline)?;
    parse(&serde_json::from_slice(&bytes).map_err(|_| Fault::Invalid)?)
}
#[test]
fn automatic_prefers_local_credential_even_if_query_fails() {
    let (host, path) = endpoint("demo.qweatherapi.com/20.012/110.028").unwrap();
    assert_eq!(path, "/weather/v1/current/20.01/110.03?lang=zh");
    for fault in [Fault::Auth, Fault::Offline, Fault::Limit, Fault::Expired] {
        let login = Login {
            host: host.clone(),
            path: path.clone(),
            header: Vec::new(),
        };
        let result = auto_source(
            Ok(Some(login)),
            |auth| {
                assert_eq!(auth.host, "demo.qweatherapi.com");
                assert_eq!(auth.path, format!("{path}&localTime=true"));
                Err(fault)
            },
            || panic!("must not consult legacy files"),
        );
        assert_eq!(result, Err(fault));
    }
}
#[test]
fn automatic_uses_legacy_only_on_missing_credential() {
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};
    for error in [ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND] {
        let result = auto_source(
            credential_error(error.to_hresult()),
            |_| panic!("no login"),
            || panic!("no fallback on read errors"),
        );
        assert_eq!(result, Err(Fault::Setup));
    }
    let result = auto_source(
        credential_error(ERROR_NOT_FOUND.to_hresult()),
        |_| panic!("no login"),
        || Err(Fault::Expired),
    );
    assert_eq!(result, Err(Fault::Expired));
}
#[test]
fn auto_source_binds_location_host_and_slot() {
    use serde_json::json;
    let mut conf = json!({"provider":"qweather","host":"demo.qweatherapi.com","credential":"demo.qweatherapi.com-1234567890123456789","location":{"position":{"lat":20.0,"lon":110.0}}});
    let (key, _, path) = daozai_route(&conf).unwrap();
    assert_eq!(
        key,
        "demo.qweatherapi.com-1234567890123456789.Daozai.Weather.QWeather"
    );
    assert!(path.contains("/current/20.00/110.00?"));
    let mut cache = conf.clone();
    cache["current"] = json!({"validTime":"2026-12-23T07:30Z","condition":{"code":"100","text":"晴"},"temperature":{"value":18,"unit":"°C"}});
    let t = timestamp("2026-12-23T07:30Z").unwrap();
    assert!(fresh_cache(&cache, Some(&conf), t + TTL - 1).is_some());
    assert!(fresh_cache(&cache, Some(&conf), t + TTL).is_none());
    conf["location"]["position"]["lat"] = json!(24.);
    assert!(fresh_cache(&cache, Some(&conf), t).is_none());
    conf["credential"] = json!("other.qweatherapi.com-123");
    assert!(daozai_route(&conf).is_none());
    conf["host"] = json!("invalid.example");
    conf["credential"] = json!("invalid.example-123");
    assert!(daozai_route(&conf).is_none());
}
#[test]
fn limited_endpoint() {
    let (host, path) = endpoint("abc.re.qweatherapi.com/31.218/121.47").unwrap();
    assert_eq!(host, "abc.re.qweatherapi.com");
    assert_eq!(path, "/weather/v1/current/31.22/121.47?lang=zh");
    for bad in [
        "bad.com/1/2",
        "x.qweatherapi.com.bad/1/2",
        "x.qweatherapi.com/91/22",
        "x.qweatherapi.com/NaN/12",
        "x.qweatherapi.com/1/2/3",
        "x.qweatherapi.com/1/2?foo",
        "user@x.qweatherapi.com/1/2",
    ] {
        assert!(endpoint(bad).is_none());
    }
}

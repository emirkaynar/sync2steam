use std::io::Cursor;

use image::{ImageFormat, ImageReader, Limits, codecs::png::PngDecoder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sync2steam_steam::ArtworkSlot;
use url::{Url, form_urlencoded};

use crate::{platform, settings::Settings, workspace::Workspace};

#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
use sync2steam_steam::Artwork;

use super::{ArtworkPreferences, SlotPreferences};

const API_HOST: &str = "www.steamgriddb.com";
const MAX_JSON: usize = 1024 * 1024;
pub(super) const MAX_IMAGE: usize = 12 * 1024 * 1024;
pub(super) const API_BAD_REQUEST: &str = "SteamGridDB returned HTTP 400.";
pub(crate) const RESPONSE_TOO_LARGE: &str = "SteamGridDB response exceeds the size limit.";
const MAX_RESULTS: usize = 96;
const MAX_DIMENSION: u32 = 4096;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ArtworkMatch {
    pub id: u32,
    pub name: String,
    pub year: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct ArtworkCandidate {
    pub id: u32,
    pub game_id: u32,
    pub slot: ArtworkSlot,
    pub width: u32,
    pub height: u32,
    pub author: Option<String>,
    pub(super) image: Url,
    pub(super) thumbnail: Option<Url>,
}

#[cfg(any(feature = "desktop", feature = "web-preview"))]
#[derive(Clone, Copy)]
pub(crate) struct ArtworkPageCursor {
    page: u32,
    preferred_dimensions: bool,
}

#[cfg(any(feature = "desktop", feature = "web-preview"))]
pub(crate) struct ArtworkCandidatePage {
    pub items: Vec<ArtworkCandidate>,
    pub next: Option<ArtworkPageCursor>,
}

pub(crate) struct Request<'a> {
    pub host: &'a str,
    pub path: String,
    pub key: Option<&'a str>,
    pub limit: usize,
}

pub(crate) struct Response {
    pub status: u16,
    pub content_type: Option<String>,
    pub retry_after: Option<u64>,
    pub body: Vec<u8>,
}

pub(crate) trait Transport {
    fn get(&self, request: Request<'_>) -> Result<Response, String>;
}

impl Workspace {
    pub fn key_present(&self) -> Result<bool, String> {
        platform::artwork_key().map(|key| key.is_some())
    }

    #[cfg(any(
        all(windows, feature = "desktop"),
        all(target_arch = "wasm32", feature = "web-preview")
    ))]
    pub fn artwork_key(&self) -> Result<Option<String>, String> {
        platform::artwork_key()
    }

    pub fn set_artwork_key(&self, key: Option<&str>) -> Result<(), String> {
        platform::set_artwork_key(key)
    }

    pub fn search_artwork(
        &self,
        settings: &Settings,
        title: &str,
    ) -> Result<Vec<ArtworkMatch>, String> {
        let key = active_key(settings)?;
        search(&platform::Network, &key, title)
    }

    pub fn artwork_candidates(
        &self,
        settings: &Settings,
        game_id: u32,
        slot: ArtworkSlot,
    ) -> Result<Vec<ArtworkCandidate>, String> {
        let key = active_key(settings)?;
        candidates(
            &platform::Network,
            &key,
            game_id,
            slot,
            &settings.artwork_preferences,
        )
    }

    #[cfg(any(feature = "desktop", feature = "web-preview"))]
    pub(crate) fn artwork_candidate_page(
        &self,
        settings: &Settings,
        game_id: u32,
        slot: ArtworkSlot,
        cursor: Option<ArtworkPageCursor>,
    ) -> Result<ArtworkCandidatePage, String> {
        let key = active_key(settings)?;
        candidate_page(
            &platform::Network,
            &key,
            game_id,
            slot,
            &settings.artwork_preferences,
            cursor,
        )
    }
}

pub(super) fn active_key(settings: &Settings) -> Result<String, String> {
    if settings.offline_artwork {
        return Err(
            "Turn off Offline artwork mode in Settings → Advanced to search SteamGridDB.".into(),
        );
    }
    platform::artwork_key()?
        .ok_or_else(|| "Save a SteamGridDB API key in Settings to search online.".into())
}

pub(crate) fn valid_key(key: &str) -> bool {
    (1..=256).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
}

#[derive(Deserialize)]
struct Envelope<T> {
    success: bool,
    data: Option<T>,
}

#[derive(Deserialize)]
pub(super) struct MatchDto {
    pub(super) id: u32,
    pub(super) name: String,
    release_date: Option<i64>,
}

#[derive(Deserialize)]
pub(super) struct ImageDto {
    pub(super) id: u32,
    pub(super) url: String,
    pub(super) thumb: Option<String>,
    pub(super) width: u32,
    pub(super) height: u32,
    author: Option<AuthorDto>,
}

#[derive(Deserialize)]
struct AuthorDto {
    name: String,
}

fn search(transport: &impl Transport, key: &str, title: &str) -> Result<Vec<ArtworkMatch>, String> {
    let mut matches = search_results(transport, key, title)?;
    matches.truncate(MAX_RESULTS);
    Ok(matches)
}

pub(super) fn search_results(
    transport: &impl Transport,
    key: &str,
    title: &str,
) -> Result<Vec<ArtworkMatch>, String> {
    let title = title.trim();
    if !display_text(title, 200) || title.contains(['/', '\\']) || matches!(title, "." | "..") {
        return Err("Enter a game title up to 200 bytes without path characters.".into());
    }
    let encoded = form_urlencoded::byte_serialize(title.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    let matches: Vec<MatchDto> = api(
        transport,
        key,
        format!("/api/v2/search/autocomplete/{encoded}"),
    )?;
    Ok(matches
        .into_iter()
        .filter(|row| row.id != 0 && display_text(&row.name, 512))
        .map(|row| ArtworkMatch {
            id: row.id,
            name: row.name,
            year: row.release_date.and_then(unix_year),
        })
        .collect())
}

fn unix_year(timestamp: i64) -> Option<u16> {
    if !(31_536_000..=4_102_444_799).contains(&timestamp) {
        return None;
    }
    let mut days = timestamp / 86_400;
    for year in 1970..=2099 {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let year_days = if leap { 366 } else { 365 };
        if days < year_days {
            return Some(year);
        }
        days -= year_days;
    }
    None
}

pub(super) fn candidates(
    transport: &impl Transport,
    key: &str,
    game_id: u32,
    slot: ArtworkSlot,
    preferences: &ArtworkPreferences,
) -> Result<Vec<ArtworkCandidate>, String> {
    if game_id == 0 {
        return Err("Select a SteamGridDB game first.".into());
    }
    let path = candidate_path("game", &game_id.to_string(), slot, preferences);
    let preference = preferences.slot(slot);
    if let Some(dimensions) = preferred_grid_dimensions(slot) {
        let preferred = candidate_rows(
            transport,
            key,
            format!("{path}&dimensions={dimensions}"),
            game_id,
            slot,
            preference,
        )?;
        if !preferred.is_empty() {
            return Ok(preferred);
        }
    }
    candidate_rows(transport, key, path, game_id, slot, preference)
}

#[cfg(any(feature = "desktop", feature = "web-preview"))]
fn candidate_page(
    transport: &impl Transport,
    key: &str,
    game_id: u32,
    slot: ArtworkSlot,
    preferences: &ArtworkPreferences,
    cursor: Option<ArtworkPageCursor>,
) -> Result<ArtworkCandidatePage, String> {
    const PAGE_SIZE: usize = 50;
    if game_id == 0 {
        return Err("Select a SteamGridDB game first.".into());
    }
    let path = candidate_path("game", &game_id.to_string(), slot, preferences);
    let dimensions = preferred_grid_dimensions(slot);
    let fetch = |cursor: ArtworkPageCursor| -> Result<ArtworkCandidatePage, String> {
        let mut request = format!("{path}&page={}&limit={PAGE_SIZE}", cursor.page);
        if cursor.preferred_dimensions
            && let Some(dimensions) = dimensions
        {
            request.push_str("&dimensions=");
            request.push_str(dimensions);
        }
        let rows: Vec<ImageDto> = api(transport, key, request)?;
        let next = (rows.len() >= PAGE_SIZE)
            .then(|| cursor.page.checked_add(1))
            .flatten()
            .map(|page| ArtworkPageCursor { page, ..cursor });
        Ok(ArtworkCandidatePage {
            items: select_candidates(rows, game_id, slot, preferences.slot(slot)),
            next,
        })
    };
    if let Some(cursor) = cursor {
        return fetch(cursor);
    }
    if dimensions.is_some() {
        let preferred = fetch(ArtworkPageCursor {
            page: 0,
            preferred_dimensions: true,
        })?;
        if !preferred.items.is_empty() {
            return Ok(preferred);
        }
    }
    fetch(ArtworkPageCursor {
        page: 0,
        preferred_dimensions: false,
    })
}

pub(super) fn candidate_path(
    platform: &str,
    ids: &str,
    slot: ArtworkSlot,
    preferences: &ArtworkPreferences,
) -> String {
    let resource = match slot {
        ArtworkSlot::Portrait | ArtworkSlot::Landscape => "grids",
        ArtworkSlot::Hero => "heroes",
        ArtworkSlot::Logo => "logos",
        ArtworkSlot::Icon => "icons",
    };
    let mimes = if matches!(slot, ArtworkSlot::Logo | ArtworkSlot::Icon) {
        "image%2Fpng"
    } else {
        "image%2Fpng%2Cimage%2Fjpeg"
    };
    let mut path = format!(
        "/api/v2/{resource}/{platform}/{ids}?mimes={mimes}&types=static&nsfw={}&humor={}&epilepsy={}",
        content_filter(preferences.adult),
        content_filter(preferences.humor),
        content_filter(preferences.flashing),
    );
    let preference = preferences.slot(slot);
    if !preference.style.is_empty()
        && preference
            .style
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
    {
        path.push_str("&styles=");
        path.push_str(&preference.style);
    }
    path
}

pub(super) fn preferred_grid_dimensions(slot: ArtworkSlot) -> Option<&'static str> {
    match slot {
        ArtworkSlot::Portrait => Some("600x900%2C342x482%2C660x930"),
        ArtworkSlot::Landscape => Some("460x215%2C920x430"),
        _ => None,
    }
}

fn candidate_rows(
    transport: &impl Transport,
    key: &str,
    path: String,
    game_id: u32,
    slot: ArtworkSlot,
    preference: &SlotPreferences,
) -> Result<Vec<ArtworkCandidate>, String> {
    let images: Vec<ImageDto> = api(transport, key, path)?;
    Ok(select_candidates(images, game_id, slot, preference))
}

pub(super) fn select_candidates(
    images: Vec<ImageDto>,
    game_id: u32,
    slot: ArtworkSlot,
    preference: &SlotPreferences,
) -> Vec<ArtworkCandidate> {
    let mut images: Vec<_> = images
        .into_iter()
        .filter_map(|row| {
            if row.id == 0
                || !(1..=MAX_DIMENSION).contains(&row.width)
                || !(1..=MAX_DIMENSION).contains(&row.height)
                || (slot == ArtworkSlot::Portrait && row.width >= row.height)
                || (slot == ArtworkSlot::Landscape && row.width <= row.height)
            {
                return None;
            }
            Some(ArtworkCandidate {
                id: row.id,
                game_id,
                slot,
                width: row.width,
                height: row.height,
                author: row
                    .author
                    .map(|author| author.name)
                    .filter(|name| display_text(name, 128)),
                image: cdn_url(&row.url)?,
                thumbnail: row.thumb.and_then(|url| cdn_url(&url)),
            })
        })
        .collect();
    if !preference.dimensions.is_empty() {
        images.sort_by_cached_key(|asset| {
            format!("{}x{}", asset.width, asset.height) != preference.dimensions
        });
    }
    images.truncate(MAX_RESULTS);
    images
}

fn content_filter(allow: bool) -> &'static str {
    if allow { "any" } else { "false" }
}

fn api<T: DeserializeOwned>(
    transport: &impl Transport,
    key: &str,
    path: String,
) -> Result<Vec<T>, String> {
    api_data(transport, key, path).map(Option::unwrap_or_default)
}

pub(super) fn api_data<T: DeserializeOwned>(
    transport: &impl Transport,
    key: &str,
    path: String,
) -> Result<Option<T>, String> {
    if !valid_key(key) {
        return Err("The SteamGridDB API key is invalid.".into());
    }
    let response = fetch(
        transport,
        Request {
            host: API_HOST,
            path,
            key: Some(key),
            limit: MAX_JSON,
        },
    )?;
    if response.status == 404 {
        return Ok(None);
    }
    check_status(&response)?;
    if media_type(response.content_type.as_deref()) != Some("application/json") {
        return Err("SteamGridDB returned an unexpected API content type.".into());
    }
    let envelope: Envelope<T> = serde_json::from_slice(&response.body)
        .map_err(|_| "SteamGridDB returned an invalid API response.")?;
    if !envelope.success {
        return Err("SteamGridDB could not complete the request.".into());
    }
    envelope
        .data
        .map(Some)
        .ok_or_else(|| "SteamGridDB API response did not contain results.".into())
}

enum DownloadFailure {
    Unusable(String),
    Service(String),
}

pub(super) fn download(transport: &impl Transport, url: &Url) -> Result<Vec<u8>, String> {
    download_checked(transport, url).map_err(|error| match error {
        DownloadFailure::Unusable(message) | DownloadFailure::Service(message) => message,
    })
}

fn download_checked(transport: &impl Transport, url: &Url) -> Result<Vec<u8>, DownloadFailure> {
    let invalid_url =
        || DownloadFailure::Unusable("SteamGridDB supplied an unsupported artwork URL.".into());
    let safe = cdn_url(url.as_str()).ok_or_else(invalid_url)?;
    let host = safe.host_str().ok_or_else(invalid_url)?;
    let response = fetch(
        transport,
        Request {
            host,
            path: safe.path().into(),
            key: None,
            limit: MAX_IMAGE,
        },
    )
    .map_err(|error| {
        if error == RESPONSE_TOO_LARGE {
            DownloadFailure::Unusable(error)
        } else {
            DownloadFailure::Service(error)
        }
    })?;
    if matches!(response.status, 404 | 410) {
        return Err(DownloadFailure::Unusable(
            "The selected SteamGridDB artwork is no longer available.".into(),
        ));
    }
    check_status(&response).map_err(DownloadFailure::Service)?;
    let mime = media_type(response.content_type.as_deref()).ok_or_else(|| {
        DownloadFailure::Unusable(
            "SteamGridDB image response did not specify a content type.".into(),
        )
    })?;
    validated_image(&response.body, Some(mime)).map_err(DownloadFailure::Unusable)?;
    Ok(response.body)
}

#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
fn automatic_asset(
    transport: &impl Transport,
    asset: &ArtworkCandidate,
    prefer_thumbnail: bool,
) -> Result<Option<Vec<u8>>, String> {
    let thumbnail = asset.thumbnail.as_ref().filter(|_| prefer_thumbnail);
    for url in thumbnail.into_iter().chain(std::iter::once(&asset.image)) {
        match download_checked(transport, url) {
            Ok(bytes)
                if prefer_thumbnail || Artwork::from_bytes(asset.slot, bytes.clone()).is_ok() =>
            {
                return Ok(Some(bytes));
            }
            Ok(_) | Err(DownloadFailure::Unusable(_)) => {}
            Err(DownloadFailure::Service(error)) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(any(
    all(windows, feature = "desktop"),
    all(target_arch = "wasm32", feature = "web-preview")
))]
pub(super) fn first_available_artwork(
    transport: &impl Transport,
    choices: impl IntoIterator<Item = ArtworkCandidate>,
    prefer_thumbnail: bool,
) -> Result<Option<(ArtworkCandidate, Vec<u8>)>, String> {
    for asset in choices.into_iter().take(4) {
        if let Some(bytes) = automatic_asset(transport, &asset, prefer_thumbnail)? {
            return Ok(Some((asset, bytes)));
        }
    }
    Ok(None)
}

fn fetch(transport: &impl Transport, request: Request<'_>) -> Result<Response, String> {
    let limit = request.limit;
    let response = transport.get(request)?;
    if response.body.len() > limit {
        return Err(RESPONSE_TOO_LARGE.into());
    }
    Ok(response)
}

fn check_status(response: &Response) -> Result<(), String> {
    match response.status {
        200 => Ok(()),
        301..=399 => Err("SteamGridDB returned an unexpected redirect.".into()),
        400 => Err(API_BAD_REQUEST.into()),
        401 | 403 => Err("SteamGridDB rejected the API key. Check the key in Settings.".into()),
        404 => Err("The selected SteamGridDB artwork is no longer available.".into()),
        429 => Err(response.retry_after.map_or_else(
            || "SteamGridDB is rate limited. Wait before trying again.".into(),
            |seconds| format!("SteamGridDB is rate limited. Retry in {seconds} seconds."),
        )),
        500..=599 => Err("SteamGridDB is temporarily unavailable. Try again later.".into()),
        status => Err(format!("SteamGridDB returned HTTP {status}.")),
    }
}

pub(super) fn display_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn media_type(content_type: Option<&str>) -> Option<&str> {
    content_type?.split(';').next().map(str::trim)
}

pub(super) fn cdn_url(raw: &str) -> Option<Url> {
    if raw.len() > 1024 || raw.contains(['\\', '\r', '\n', '\t']) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    const DIRECTORIES: [&str; 8] = [
        "grid",
        "grid_thumb",
        "hero",
        "hero_thumb",
        "logo",
        "logo_thumb",
        "icon",
        "icon_thumb",
    ];
    let mut path = url.path().split('/').skip(1);
    let directory = path.next()?;
    let filename = path.next()?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("cdn.steamgriddb.com" | "cdn2.steamgriddb.com")
        )
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !DIRECTORIES.contains(&directory)
        || path.next().is_some()
        || !display_text(filename, 128)
        || !filename
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return None;
    }
    Some(url)
}

pub(super) fn validated_image(
    bytes: &[u8],
    expected_mime: Option<&str>,
) -> Result<&'static str, String> {
    if bytes.len() > MAX_IMAGE {
        return Err("Artwork exceeds the 12 MiB size limit.".into());
    }
    let (format, mime, extension) = match image::guess_format(bytes) {
        Ok(ImageFormat::Png) => (ImageFormat::Png, "image/png", "png"),
        Ok(ImageFormat::Jpeg) => (ImageFormat::Jpeg, "image/jpeg", "jpg"),
        _ => return Err("Artwork must be a static PNG or JPEG image.".into()),
    };
    if expected_mime.is_some_and(|expected| expected != mime) {
        return Err("The image content type does not match its bytes.".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    if format == ImageFormat::Png
        && PngDecoder::with_limits(Cursor::new(bytes), limits.clone())
            .and_then(|decoder| decoder.is_apng())
            .map_err(|_| "PNG is invalid or exceeds the decode limits.")?
    {
        return Err("Animated PNG artwork is unsupported.".into());
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|_| "Artwork is invalid or exceeds the decode limits.")?;
    Ok(extension)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct Mock {
        response: RefCell<Option<Response>>,
        called: Cell<usize>,
        verify: fn(Request<'_>),
    }

    impl Mock {
        fn response(
            status: u16,
            content_type: Option<&str>,
            body: Vec<u8>,
            verify: fn(Request<'_>),
        ) -> Self {
            Self {
                response: RefCell::new(Some(Response {
                    status,
                    content_type: content_type.map(str::to_owned),
                    retry_after: Some(7),
                    body,
                })),
                called: Cell::new(0),
                verify,
            }
        }
    }

    impl Transport for Mock {
        fn get(&self, request: Request<'_>) -> Result<Response, String> {
            self.called.set(self.called.get() + 1);
            (self.verify)(request);
            self.response
                .borrow_mut()
                .take()
                .ok_or_else(|| "unexpected repeat request".into())
        }
    }

    #[cfg(any(feature = "desktop", feature = "web-preview"))]
    #[test]
    fn gallery_requests_additional_pages_past_the_single_response_limit() {
        fn body(start: u32) -> Vec<u8> {
            let data: Vec<_> = (start..start + 50)
                .map(|id| {
                    serde_json::json!({
                        "id": id, "url": "https://cdn.steamgriddb.com/grid/example.png",
                        "width": 600, "height": 900
                    })
                })
                .collect();
            serde_json::to_vec(&serde_json::json!({"success": true, "data": data})).unwrap()
        }
        let first = Mock::response(200, Some("application/json"), body(1), |request| {
            assert!(request.path.contains("&page=0&limit=50&dimensions="));
        });
        let second = Mock::response(200, Some("application/json"), body(51), |request| {
            assert!(request.path.contains("&page=1&limit=50&dimensions="));
        });
        let end = Mock::response(
            200,
            Some("application/json"),
            br#"{"success":true,"data":[]}"#.to_vec(),
            |request| {
                assert!(request.path.contains("&page=2&limit=50&dimensions="));
            },
        );
        let prefs = ArtworkPreferences::default();
        let slot = ArtworkSlot::Portrait;
        let first = candidate_page(&first, "fixture-key", 7, slot, &prefs, None).unwrap();
        let second = candidate_page(
            &second,
            "fixture-key",
            7,
            slot,
            &prefs,
            Some(first.next.unwrap()),
        )
        .unwrap();
        assert_eq!(first.items.len() + second.items.len(), 100);
        assert_eq!(second.items[0].id, 51);
        let last = candidate_page(
            &end,
            "fixture-key",
            7,
            slot,
            &prefs,
            Some(second.next.unwrap()),
        )
        .unwrap();
        assert!(last.items.is_empty() && last.next.is_none());
    }

    pub(in crate::artwork) fn png() -> Vec<u8> {
        let mut buffer = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(3, 4, image::Rgb([16, 87, 105]))
            .write_to(&mut buffer, ImageFormat::Png)
            .unwrap();
        buffer.into_inner()
    }

    #[test]
    fn sends_only_the_encoded_title_to_the_api_with_the_key() {
        let response = br#"{"success":true,"data":[{"id":7,"name":"Game: Deux & trois","release_date":946684800}]}"#;
        let mock = Mock::response(
            200,
            Some("application/json; charset=UTF-8"),
            response.into(),
            |request| {
                assert_eq!(request.host, "www.steamgriddb.com");
                assert_eq!(
                    request.path,
                    "/api/v2/search/autocomplete/Game%3A%20Deux%20%26%20trois"
                );
                assert_eq!(request.key, Some("synthetic-key"));
                assert_eq!(request.limit, MAX_JSON);
            },
        );
        let results = search(&mock, "synthetic-key", " Game: Deux & trois ").unwrap();
        assert_eq!(results[0].id, 7);
        assert_eq!(results[0].year, Some(2000));
        assert!(search(&mock, "synthetic-key", "C:\\program files\\private").is_err());
        assert!(search(&mock, "fake\r\nInjected: value", "Game").is_err());
        assert_eq!(mock.called.get(), 1);
    }

    #[test]
    fn downloads_only_from_validated_cdn_and_never_sends_the_key() {
        let mock = Mock::response(200, Some("image/png"), png(), |request| {
            assert_eq!(request.host, "cdn.steamgriddb.com");
            assert_eq!(request.path, "/grid/content.png");
            assert_eq!(request.key, None);
            assert_eq!(request.limit, MAX_IMAGE);
        });
        let accepted = Url::parse("https://cdn.steamgriddb.com/grid/content.png").unwrap();
        assert_eq!(download(&mock, &accepted).unwrap(), png());
        for raw in [
            "http://cdn.steamgriddb.com/grid/content.png",
            "https://cdn.steamgriddb.com.evil.example/grid/content.png",
            "https://attacker@cdn.steamgriddb.com/grid/content.png",
            "https://cdn.steamgriddb.com:444/grid/content.png",
            "https://cdn.steamgriddb.com/grid/%2Fprivate.png",
            "https://cdn.steamgriddb.com/grid/content.png?key=secret",
            "https://cdn.steamgriddb.com/grid/content.png#token",
        ] {
            assert!(download(&mock, &Url::parse(raw).unwrap()).is_err(), "{raw}");
        }
        assert_eq!(mock.called.get(), 1);
    }

    #[test]
    fn lists_only_eligible_images_for_the_selected_game_and_slot() {
        let rows = serde_json::json!({"success": true, "data": [
            {"id": 11, "url": "https://cdn2.steamgriddb.com/grid/portrait.png", "thumb": "https://cdn.steamgriddb.com/grid_thumb/portrait.png", "width": 600, "height": 900, "author": {"name": "Synthetic Artist"}},
            {"id": 12, "url": "https://example.invalid/grid/wrong-origin.png", "width": 600, "height": 900},
            {"id": 13, "url": "https://cdn.steamgriddb.com/grid/landscape.png", "width": 920, "height": 430},
            {"id": 14, "url": "https://cdn.steamgriddb.com/grid/oversized.png", "width": 600, "height": 6000}
        ]});
        let mock = Mock::response(
            200,
            Some("application/json"),
            rows.to_string().into_bytes(),
            |request| {
                assert_eq!(request.host, API_HOST);
                assert_eq!(request.key, Some("synthetic-key"));
                assert!(request.path.starts_with("/api/v2/grids/game/7?"));
                assert!(request.path.contains("types=static"));
                assert!(request.path.contains("dimensions=600x900"));
            },
        );
        let results = candidates(
            &mock,
            "synthetic-key",
            7,
            ArtworkSlot::Portrait,
            &ArtworkPreferences::default(),
        )
        .unwrap();
        assert_eq!(results.len(), 1);
        let image = &results[0];
        assert_eq!(
            (image.id, image.game_id, image.slot),
            (11, 7, ArtworkSlot::Portrait)
        );
        assert_eq!(image.author.as_deref(), Some("Synthetic Artist"));
        assert_eq!(
            image.thumbnail.as_ref().unwrap().path(),
            "/grid_thumb/portrait.png"
        );
        assert_eq!(mock.called.get(), 1);
    }

    #[test]
    fn alternate_grid_sizes_keep_the_image_direction_and_content_filters() {
        struct GridFixture(Cell<usize>);
        impl Transport for GridFixture {
            fn get(&self, request: Request<'_>) -> Result<Response, String> {
                let call = self.0.get();
                self.0.set(call + 1);
                assert_eq!(request.path.contains("&dimensions="), call == 0);
                assert!(
                    request
                        .path
                        .contains("nsfw=false&humor=false&epilepsy=false")
                );
                let rows = match call {
                    0 => serde_json::json!([]),
                    1 => serde_json::json!([
                        {"id": 10, "url": "https://cdn.steamgriddb.com/grid/portrait.png", "width": 512, "height": 768},
                        {"id": 11, "url": "https://cdn.steamgriddb.com/grid/wide.png", "width": 768, "height": 512}
                    ]),
                    _ => panic!("unexpected grid request"),
                };
                Ok(Response {
                    status: 200,
                    content_type: Some("application/json".to_owned()),
                    retry_after: None,
                    body: serde_json::json!({"success":true, "data":rows})
                        .to_string()
                        .into_bytes(),
                })
            }
        }
        let fixture = GridFixture(Cell::new(0));
        let assets = candidates(
            &fixture,
            "synthetic-key",
            7,
            ArtworkSlot::Portrait,
            &ArtworkPreferences::default(),
        )
        .unwrap();
        assert_eq!(fixture.0.get(), 2);
        assert_eq!(
            assets.iter().map(|asset| asset.id).collect::<Vec<_>>(),
            [10]
        );
    }

    #[cfg(any(
        all(windows, feature = "desktop"),
        all(target_arch = "wasm32", feature = "web-preview")
    ))]
    #[test]
    fn tries_original_then_next_asset_and_stops_at_rate_limit() {
        struct AssetFixture {
            paths: RefCell<Vec<String>>,
            throttled: bool,
        }
        impl Transport for AssetFixture {
            fn get(&self, request: Request<'_>) -> Result<Response, String> {
                assert_eq!(request.key, None);
                self.paths.borrow_mut().push(request.path.clone());
                let (status, body) = match request.path.as_str() {
                    "/grid_thumb/old.png" if self.throttled => (429, Vec::new()),
                    "/grid_thumb/old.png" => (404, Vec::new()),
                    "/grid/old.png" => (200, b"not a PNG".to_vec()),
                    "/grid_thumb/new.png" => (200, png()),
                    _ => panic!("unexpected asset request {}", request.path),
                };
                Ok(Response {
                    status,
                    content_type: Some("image/png".into()),
                    retry_after: Some(30),
                    body,
                })
            }
        }
        let assets = ["old", "new"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| ArtworkCandidate {
                id: index as u32 + 1,
                game_id: 7,
                slot: ArtworkSlot::Portrait,
                width: 600,
                height: 900,
                author: None,
                image: Url::parse(&format!("https://cdn.steamgriddb.com/grid/{name}.png")).unwrap(),
                thumbnail: Some(
                    Url::parse(&format!(
                        "https://cdn2.steamgriddb.com/grid_thumb/{name}.png"
                    ))
                    .unwrap(),
                ),
            })
            .collect::<Vec<_>>();
        let fixture = AssetFixture {
            paths: RefCell::new(Vec::new()),
            throttled: false,
        };
        let (asset, bytes) = first_available_artwork(&fixture, assets.clone(), true)
            .unwrap()
            .unwrap();
        assert_eq!(asset.id, 2);
        assert_eq!(bytes, png());
        assert_eq!(
            *fixture.paths.borrow(),
            [
                "/grid_thumb/old.png",
                "/grid/old.png",
                "/grid_thumb/new.png"
            ]
        );

        let fixture = AssetFixture {
            paths: RefCell::new(Vec::new()),
            throttled: true,
        };
        assert!(
            first_available_artwork(&fixture, assets, true)
                .unwrap_err()
                .contains("30 seconds")
        );
        assert_eq!(*fixture.paths.borrow(), ["/grid_thumb/old.png"]);
    }

    #[test]
    fn redirects_and_response_errors_do_not_expose_or_retry_credentials() {
        let expected = [
            (302, "redirect"),
            (401, "rejected"),
            (429, "7 seconds"),
            (503, "temporarily"),
        ];
        for (status, message) in expected {
            let mock = Mock::response(status, None, b"untrusted-secret-content".into(), |_| {});
            let error = search(&mock, "synthetic-key", "Sample").unwrap_err();
            assert!(error.contains(message), "{error}");
            assert!(
                !error.contains("synthetic-key") && !error.contains("untrusted-secret-content")
            );
            assert_eq!(mock.called.get(), 1);
        }
    }

    #[test]
    fn limits_response_and_verifies_raster_bytes() {
        assert!(validated_image(b"image/png", None).is_err());
        assert!(validated_image(&png(), Some("image/jpeg")).is_err());
        let png = png();
        assert!(validated_image(&png[..png.len() / 2], Some("image/png")).is_err());
        let mock = Mock::response(200, Some("application/json"), vec![0; MAX_JSON + 1], |_| {});
        assert!(
            search(&mock, "synthetic-key", "Sample")
                .unwrap_err()
                .contains("size limit")
        );
    }
}

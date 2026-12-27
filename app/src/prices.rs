//! Downloads the table of model prices. Nothing else in the app uses the
//! network.

use std::time::Duration;

use anyhow::Result;
use anyhow::ensure;
use hh_library::Download;
use hh_library::PRICES_URL;
use reqwest::Client;
use reqwest::StatusCode;
use reqwest::header::ETAG;
use reqwest::header::IF_NONE_MATCH;

const PATIENCE: Duration = Duration::from_secs(30);
/// Several times the size of the table.
const LARGEST: usize = 64 << 20;

/// Nothing when the table with this tag is still the current one. Stops when it
/// is no longer wanted.
pub async fn download(
    known: Option<String>,
    is_wanted: impl Fn() -> bool,
) -> Result<Option<Download>> {
    let client = Client::builder()
        .https_only(true)
        .timeout(PATIENCE)
        .build()?;
    let mut request = client.get(PRICES_URL);
    if let Some(etag) = known {
        request = request.header(IF_NONE_MATCH, etag);
    }
    let mut response = request.send().await?;
    if response.status() == StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    response.error_for_status_ref()?;
    let etag = response.headers().get(ETAG);
    let etag = etag.and_then(|etag| etag.to_str().ok()).map(str::to_owned);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(is_wanted(), "estimates were turned off");
        ensure!(
            bytes.len() + chunk.len() <= LARGEST,
            "the table is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(Download { etag, bytes }))
}

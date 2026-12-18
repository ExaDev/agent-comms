//! Verifying Key Server (VKS) URL normalisation and response handling (`#188`, `#498`).
//!
//! Never acts as a trust anchor: the caller still pins/verifies the fetched armored public key's
//! fingerprint inside [`crate::connection_code::ConnectionCodeLedger`].

/// `keys.openpgp.org` VKS endpoint used when redeeming a signed connection code by fingerprint.
pub const KEYSERVER_BASE_URL: &str = "https://keys.openpgp.org/vks/v1/by-fingerprint";

/// Prepared request for fetching an armored OpenPGP public key from keys.openpgp.org.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyserverRequest {
    pub segment: String,
    pub url: String,
}

/// HTTP response returned by a host-supplied [`KeyserverFetcher`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyserverHttpResponse {
    pub ok: bool,
    pub status: u16,
    pub body: String,
}

/// Host HTTP callback used by native callers of [`fetch_pgp_public_key_by_fingerprint`].
pub trait KeyserverFetcher {
    /// Performs an HTTP GET for `url`.
    ///
    /// # Errors
    ///
    /// Returns a transport error message if the HTTP request itself could not complete.
    fn fetch(&self, url: &str) -> Result<KeyserverHttpResponse, String>;
}

/// Strips ASCII/Unicode whitespace and colons, uppercasing hex for the VKS URL path.
#[must_use]
pub fn to_keyserver_path_segment(fingerprint: &str) -> String {
    fingerprint
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != ':')
        .flat_map(char::to_uppercase)
        .collect()
}

/// Builds the exact VKS lookup URL against an explicit `base_url` and normalised fingerprint segment.
#[must_use]
pub fn prepare_keyserver_request_with_base(base_url: &str, fingerprint: &str) -> KeyserverRequest {
    let segment = to_keyserver_path_segment(fingerprint);
    let trimmed = base_url.trim_end_matches('/');
    let url = format!("{trimmed}/{segment}");
    KeyserverRequest { segment, url }
}

/// Builds the exact VKS lookup URL against [`KEYSERVER_BASE_URL`] and normalised fingerprint segment.
#[must_use]
pub fn prepare_keyserver_request(fingerprint: &str) -> KeyserverRequest {
    prepare_keyserver_request_with_base(KEYSERVER_BASE_URL, fingerprint)
}

/// Validates a VKS HTTP response status, formatting the standard failure error on non-2xx.
///
/// # Errors
///
/// Returns an error naming `segment` and `status` when `ok` is false.
pub fn finish_keyserver_response(
    segment: &str,
    ok: bool,
    status: u16,
    body: String,
) -> Result<String, String> {
    if !ok {
        return Err(format!(
            "Keyserver lookup for fingerprint {segment} failed: HTTP {status}"
        ));
    }
    Ok(body)
}

/// Fetches the armored public key for `fingerprint` via `fetcher`.
///
/// # Errors
///
/// Returns an error if the request fails or responds with a non-2xx status.
pub fn fetch_pgp_public_key_by_fingerprint(
    fingerprint: &str,
    fetcher: &dyn KeyserverFetcher,
) -> Result<String, String> {
    let req = prepare_keyserver_request(fingerprint);
    let resp = fetcher.fetch(&req.url)?;
    finish_keyserver_response(&req.segment, resp.ok, resp.status, resp.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeFetcher {
        ok: bool,
        status: u16,
        body: String,
    }

    impl KeyserverFetcher for FakeFetcher {
        fn fetch(&self, _url: &str) -> Result<KeyserverHttpResponse, String> {
            Ok(KeyserverHttpResponse {
                ok: self.ok,
                status: self.status,
                body: self.body.clone(),
            })
        }
    }

    #[test]
    fn normalises_fingerprint_url_and_handles_http_status() {
        let req = prepare_keyserver_request("aabb:ccdd:eeff:0011 ");
        assert_eq!(req.segment, "AABBCCDDEEFF0011");
        assert_eq!(
            req.url,
            "https://keys.openpgp.org/vks/v1/by-fingerprint/AABBCCDDEEFF0011"
        );

        let with_slash =
            prepare_keyserver_request_with_base("https://127.0.0.1:8443/vks/", "aa:bb ");
        assert_eq!(
            with_slash,
            KeyserverRequest {
                segment: "AABB".to_owned(),
                url: "https://127.0.0.1:8443/vks/AABB".to_owned(),
            }
        );
        let without_slash =
            prepare_keyserver_request_with_base("https://127.0.0.1:8443/vks", "cc dd");
        assert_eq!(
            without_slash,
            KeyserverRequest {
                segment: "CCDD".to_owned(),
                url: "https://127.0.0.1:8443/vks/CCDD".to_owned(),
            }
        );

        let fetcher = FakeFetcher {
            ok: true,
            status: 200,
            body: "armored".to_owned(),
        };
        assert_eq!(
            fetch_pgp_public_key_by_fingerprint("aabb:ccdd", &fetcher).unwrap(),
            "armored"
        );

        let not_found = FakeFetcher {
            ok: false,
            status: 404,
            body: "not found".to_owned(),
        };
        let err = fetch_pgp_public_key_by_fingerprint("00", &not_found).unwrap_err();
        assert!(err.contains("HTTP 404"));
        assert!(err.contains("00"));
    }
}

//! Pictures named by third parties: NFT images, object images and coin icons.
//!
//! Anyone can send an object to a wallet, so an image address is untrusted input. An image is
//! only ever fetched over HTTPS from a public host name, every redirect is checked by the same
//! rules, the size is bounded, and the type is decided from the bytes and not from what the
//! server claims. The result is a `data:` URL for an `<img>`, where an SVG can neither run
//! scripts nor load anything else.
//!
//! This is a library API for an app; no MCP tool downloads images.

use std::time::Duration;

use crate::crypto::base64;

/// Images larger than this are not shown.
pub const MAX_IMAGE_BYTES: usize = 6 * 1024 * 1024;
/// A picture kept on-chain as a `data:` URL is bounded by the size of an object.
const MAX_INLINE_CHARS: usize = 512 * 1024;
const MAX_URL_CHARS: usize = 2048;
const MAX_REDIRECTS: usize = 4;
const IMAGE_TIMEOUT: Duration = Duration::from_secs(15);
/// Public IPFS gateways limit how often one address may ask, so several are tried.
const IPFS_GATEWAYS: [&str; 3] = [
    "https://gateway.pinata.cloud/ipfs/",
    "https://ipfs.io/ipfs/",
    "https://dweb.link/ipfs/",
];

/// The image type by its first bytes; `None` for anything an `<img>` should not be given.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 12 && matches!(&bytes[4..12], b"ftypavif" | b"ftypavis") {
        return Some("image/avif");
    }
    is_svg(bytes).then_some("image/svg+xml")
}

/// Whether the first element is `<svg>`, after an XML declaration, doctype and comments.
fn is_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        let end = if rest.starts_with("<?") {
            "?>"
        } else if rest.starts_with("<!--") {
            "-->"
        } else if rest.starts_with("<!") {
            ">"
        } else {
            break;
        };
        match rest.find(end) {
            Some(at) => rest = rest[at + end.len()..].trim_start(),
            None => return false,
        }
    }
    rest.strip_prefix("<svg")
        .and_then(|r| r.chars().next())
        .is_some_and(|c| c.is_whitespace() || c == '>')
}

/// `https://host/...` with a public host name, the standard port and no user name.
pub fn check_web_url(url: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("image address refused: {why}"));
    if url.len() > MAX_URL_CHARS {
        return refuse("too long");
    }
    if !url.bytes().all(|b| b.is_ascii_graphic()) || url.contains('\\') {
        return refuse("not a plain URL");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return refuse("not https");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return refuse("contains a user name");
    }
    let host = authority
        .strip_suffix(":443")
        .unwrap_or(authority)
        .to_ascii_lowercase();
    if host.contains([':', '[', ']', '%']) {
        return refuse("not a public host name");
    }
    let labels: Vec<&str> = host.split('.').collect();
    let last = labels.last().copied().unwrap_or_default();
    // A name whose last label is a number is an IP address in one of its many spellings.
    let numeric = last.starts_with(|c: char| c.is_ascii_digit());
    let local = matches!(
        last,
        "localhost" | "local" | "internal" | "lan" | "home" | "onion"
    ) || host.ends_with(".home.arpa");
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) || numeric || local {
        return refuse("not a public host name");
    }
    Ok(())
}

/// Percent-encodes what is often left raw in image links (spaces and non-ASCII letters).
fn encode_loose(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for b in url.bytes() {
        if b == b' ' || !b.is_ascii() {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(char::from(b));
        }
    }
    out
}

/// An image address as this wallet uses it: an `https` URL or an inline `data:image/` one.
/// `ipfs://` and `ar://` become gateway URLs, `http://` is upgraded, anything else is `None`.
pub fn normalize_image_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.starts_with("data:") {
        return inline_image(raw).map(|_| raw.to_string());
    }
    if raw.len() > MAX_URL_CHARS {
        return None;
    }
    let url = if let Some(path) = raw.strip_prefix("ipfs://") {
        let path = path.strip_prefix("ipfs/").unwrap_or(path);
        if path.is_empty() {
            return None;
        }
        format!("{}{path}", IPFS_GATEWAYS[0])
    } else if let Some(id) = raw.strip_prefix("ar://") {
        format!("https://arweave.net/{id}")
    } else if let Some(rest) = raw.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        raw.to_string()
    };
    let url = encode_loose(&url);
    check_web_url(&url).is_ok().then_some(url)
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match escaped {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    out
}

/// The bytes of a `data:image/...` URL.
fn inline_image(url: &str) -> Option<Vec<u8>> {
    if url.len() > MAX_INLINE_CHARS {
        return None;
    }
    let (head, body) = url.strip_prefix("data:image/")?.split_once(',')?;
    if head.to_ascii_lowercase().ends_with(";base64") {
        let decoded = String::from_utf8(percent_decode(body)).ok()?;
        let compact: String = decoded.chars().filter(|c| !c.is_whitespace()).collect();
        base64::decode(&compact).ok()
    } else {
        Some(percent_decode(body))
    }
}

/// The image as a `data:` URL whose type comes from its bytes.
fn to_data_url(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("the image is too large".to_string());
    }
    let mime = sniff(bytes).ok_or("the address does not lead to an image")?;
    Ok(format!("data:{mime};base64,{}", base64::encode(bytes)))
}

/// Where else the same IPFS file can be had, the given address first.
fn candidates(url: &str) -> Vec<String> {
    let mut all = vec![url.to_string()];
    if let Some((_, path)) = url.split_once("/ipfs/")
        && !path.is_empty()
    {
        for gateway in IPFS_GATEWAYS {
            let other = format!("{gateway}{path}");
            if !all.contains(&other) {
                all.push(other);
            }
        }
    }
    all
}

fn redirect_target(from: &str, location: &str) -> Result<String, String> {
    let location = encode_loose(location.trim());
    let origin_end = from["https://".len()..]
        .find(['/', '?', '#'])
        .map_or(from.len(), |at| at + "https://".len());
    let next = if location.starts_with("//") {
        format!("https:{location}")
    } else if location.starts_with('/') {
        format!("{}{location}", &from[..origin_end])
    } else if location.contains("://") {
        location
    } else {
        let path = from.split(['?', '#']).next().unwrap_or(from);
        let dir = path
            .rfind('/')
            .filter(|at| *at >= origin_end)
            .map_or(&from[..origin_end], |at| &path[..at]);
        format!("{dir}/{location}")
    };
    check_web_url(&next)?;
    Ok(next)
}

/// One HTTP answer, redirects not followed.
pub struct Reply {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

/// Fetches without following redirects and without reading more than `MAX_IMAGE_BYTES`.
pub trait ImageTransport {
    fn get(&self, url: &str) -> Result<Reply, String>;
}

fn follow(http: &dyn ImageTransport, start: &str) -> Result<String, String> {
    let mut url = start.to_string();
    check_web_url(&url)?;
    for _ in 0..=MAX_REDIRECTS {
        let reply = http.get(&url)?;
        match (reply.status, reply.location) {
            (200, _) => return to_data_url(&reply.body),
            (301 | 302 | 303 | 307 | 308, Some(location)) => {
                url = redirect_target(&url, &location)?;
            }
            (status, _) => return Err(format!("HTTP status {status}")),
        }
    }
    Err("too many redirects".to_string())
}

/// Loads an image address from a wallet, object or token list as a `data:` URL.
pub fn load_image(http: &dyn ImageTransport, raw: &str) -> Result<String, String> {
    let url = normalize_image_url(raw).ok_or("image address refused")?;
    if let Some(bytes) = inline_image(&url) {
        return to_data_url(&bytes);
    }
    let mut first_error = None;
    for candidate in candidates(&url) {
        match follow(http, &candidate) {
            Ok(image) => return Ok(image),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    Err(first_error.unwrap_or_default())
}

/// The real transport. Sends nothing that names this wallet.
pub struct UreqImages {
    agent: ureq::Agent,
}

impl UreqImages {
    pub fn new() -> UreqImages {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(IMAGE_TIMEOUT))
            .max_redirects(0)
            .https_only(true)
            .http_status_as_error(false)
            .user_agent("image-loader/1.0")
            .build();
        UreqImages {
            agent: config.into(),
        }
    }
}

impl Default for UreqImages {
    fn default() -> Self {
        UreqImages::new()
    }
}

impl ImageTransport for UreqImages {
    fn get(&self, url: &str) -> Result<Reply, String> {
        let mut response = self
            .agent
            .get(url)
            .header("accept", "image/*")
            .call()
            .map_err(|e| format!("request failed: {e}"))?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body = if status == 200 {
            response
                .body_mut()
                .with_config()
                .limit(MAX_IMAGE_BYTES as u64)
                .read_to_vec()
                .map_err(|e| format!("could not read the image: {e}"))?
        } else {
            vec![]
        };
        Ok(Reply {
            status,
            location,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    #[derive(Default)]
    struct Web {
        pages: Vec<(&'static str, u16, &'static str, &'static [u8])>,
        asked: RefCell<Vec<String>>,
    }

    impl ImageTransport for Web {
        fn get(&self, url: &str) -> Result<Reply, String> {
            self.asked.borrow_mut().push(url.to_string());
            let (_, status, location, body) = self
                .pages
                .iter()
                .find(|p| p.0 == url)
                .ok_or("request failed")?;
            Ok(Reply {
                status: *status,
                location: (!location.is_empty()).then(|| location.to_string()),
                body: body.to_vec(),
            })
        }
    }

    #[test]
    fn the_type_comes_from_the_bytes() {
        assert_eq!(sniff(PNG), Some("image/png"));
        assert_eq!(sniff(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
        assert_eq!(sniff(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(b"\0\0\0\x1cftypavif"), Some("image/avif"));
        for svg in [
            "<svg xmlns='x'/>",
            "\u{feff} <?xml version=\"1.0\"?>\n<!-- logo -->\n<!DOCTYPE svg>\n<svg>",
        ] {
            assert_eq!(sniff(svg.as_bytes()), Some("image/svg+xml"), "{svg}");
        }
        for other in [
            &b""[..],
            b"<html><svg></svg></html>",
            b"<svgx>",
            b"<!-- never closed <svg>",
            b"RIFF\0\0\0\0WAVEfmt ",
            b"\0\0\0\x1cftypmp42",
            b"%PDF-1.7",
        ] {
            assert_eq!(sniff(other), None, "{other:?}");
        }
    }

    #[test]
    fn only_public_https_hosts_are_contacted() {
        for ok in [
            "https://example.com/a.png",
            "https://example.com:443/a.png?x=1#y",
            "https://1inch.example.io",
        ] {
            assert!(check_web_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://example.com/a.png",
            "file:///etc/passwd",
            "https://localhost/a",
            "https://router.local/a",
            "https://metadata.google.internal/",
            "https://nas.home.arpa/",
            "https://127.0.0.1/a",
            "https://127.1/a",
            "https://2130706433/a",
            "https://0x7f.0.0.0x1/a",
            "https://[::1]/a",
            "https://example.com:8443/a",
            "https://example.com@127.0.0.1/a",
            "https://user@example.com/a",
            "https://example.com\\@evil.com/",
            "https://intranet/a",
            "https://example.com./a",
            "https:///a",
            "https://exa mple.com/",
            "javascript:alert(1)",
        ] {
            assert!(check_web_url(bad).is_err(), "{bad}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_CHARS));
        assert!(check_web_url(&long).is_err());
    }

    #[test]
    fn addresses_are_normalized() {
        let n = |s: &str| normalize_image_url(s);
        assert_eq!(
            n("ipfs://Qm1/a b.png").as_deref(),
            Some("https://gateway.pinata.cloud/ipfs/Qm1/a%20b.png")
        );
        assert_eq!(n("ipfs://ipfs/Qm1"), n("ipfs://Qm1"));
        assert_eq!(n("ar://abc").as_deref(), Some("https://arweave.net/abc"));
        assert_eq!(
            n(" http://example.com/é ").as_deref(),
            Some("https://example.com/%C3%A9")
        );
        for bad in [
            "",
            "ipfs://",
            "QmBareHash",
            "walrus://x",
            "data:text/html,<b>",
        ] {
            assert_eq!(n(bad), None, "{bad}");
        }
    }

    #[test]
    fn inline_pictures_are_decoded_and_checked() {
        let web = Web::default();
        let svg = "data:image/svg+xml;utf8,%3Csvg%3E%3C/svg%3E";
        assert_eq!(
            load_image(&web, svg).unwrap(),
            format!(
                "data:image/svg+xml;base64,{}",
                base64::encode(b"<svg></svg>")
            )
        );
        let png = format!("data:image/png;base64,{}", base64::encode(PNG));
        assert_eq!(load_image(&web, &png).unwrap(), png);
        // The label does not matter, the bytes do.
        let html = format!("data:image/png;base64,{}", base64::encode(b"<html>"));
        assert!(load_image(&web, &html).is_err());
        assert!(load_image(&web, "data:image/png;base64,***").is_err());
        assert!(web.asked.borrow().is_empty());
        assert_eq!(percent_decode("100%"), b"100%");
        assert_eq!(percent_decode("%zz%41"), b"%zzA");
    }

    #[test]
    fn every_redirect_is_checked() {
        let web = Web {
            pages: vec![
                ("https://a.io/x/y?q", 302, "/z", b""),
                ("https://a.io/z", 301, "//b.io/w/v", b""),
                ("https://b.io/w/v", 307, "c.png", b""),
                ("https://b.io/w/c.png", 200, "", PNG),
                ("https://evil.io/a", 302, "https://127.0.0.1/admin", b""),
                ("https://evil.io/b", 302, "http://b.io/w/c.png", b""),
                ("https://loop.io/a", 302, "/a", b""),
            ],
            ..Web::default()
        };
        assert!(
            load_image(&web, "https://a.io/x/y?q")
                .unwrap()
                .starts_with("data:image/png")
        );
        assert!(load_image(&web, "https://evil.io/a").is_err());
        assert!(load_image(&web, "https://evil.io/b").is_err());
        assert_eq!(
            load_image(&web, "https://loop.io/a").unwrap_err(),
            "too many redirects"
        );
        assert!(!web.asked.borrow().iter().any(|u| u.contains("127.0.0.1")));
        assert_eq!(
            redirect_target("https://a.io", "c.png").unwrap(),
            "https://a.io/c.png"
        );
    }

    #[test]
    fn ipfs_files_are_tried_on_several_gateways() {
        let web = Web {
            pages: vec![
                ("https://dead.example/ipfs/Qm1/1.png", 410, "", b""),
                (
                    "https://gateway.pinata.cloud/ipfs/Qm1/1.png",
                    429,
                    "",
                    b"slow down",
                ),
                ("https://ipfs.io/ipfs/Qm1/1.png", 200, "", PNG),
            ],
            ..Web::default()
        };
        assert!(load_image(&web, "https://dead.example/ipfs/Qm1/1.png").is_ok());
        assert_eq!(web.asked.borrow().len(), 3);
        assert_eq!(candidates("ipfs://x").len(), 1);
        assert_eq!(
            load_image(&web, "https://dead.example/ipfs/Qm2").unwrap_err(),
            "request failed"
        );
    }

    #[test]
    fn pages_that_are_not_images_are_refused() {
        let web = Web {
            pages: vec![("https://a.io/p", 200, "", b"<html>hello</html>")],
            ..Web::default()
        };
        assert!(
            load_image(&web, "https://a.io/p")
                .unwrap_err()
                .contains("not lead to an image")
        );
        assert!(to_data_url(&vec![0; MAX_IMAGE_BYTES + 1]).is_err());
    }
}

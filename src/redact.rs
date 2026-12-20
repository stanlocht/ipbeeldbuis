//! Hide credentials embedded in playlist / EPG URLs before showing them.
//!
//! IPTV URLs commonly carry secrets in one of three places:
//! - userinfo:      `http://user:secret@host/list.m3u`
//! - query string:  `http://host/get.php?username=user&password=secret`
//! - Xtream paths:  `http://host/live/user/secret/123.ts`

const MASK: &str = "*****";

const SECRET_KEYS: &[&str] = &[
    "password", "pass", "passwd", "pwd", "token", "key", "apikey", "api_key", "auth", "secret",
];

const XTREAM_PATH_KINDS: &[&str] = &["live", "movie", "series", "playlist", "timeshift"];

/// Return `url` with passwords, tokens and keys replaced by `*****`.
/// Strings that are not URLs (e.g. local file paths) are returned unchanged.
pub fn redact_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let (scheme, rest) = url.split_at(scheme_end + 3);

    // Split off the fragment, then the query, then the authority.
    let (rest, fragment) = match rest.find('#') {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    let (rest, query) = match rest.find('?') {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };

    let mut out = String::with_capacity(url.len());
    out.push_str(scheme);
    out.push_str(&redact_authority(authority));
    out.push_str(&redact_path(path));
    if let Some(q) = query {
        out.push('?');
        out.push_str(&redact_query(q));
    }
    if let Some(f) = fragment {
        out.push_str(f);
    }
    out
}

fn redact_authority(authority: &str) -> String {
    match authority.rfind('@') {
        Some(at) => {
            let (userinfo, host) = authority.split_at(at);
            match userinfo.find(':') {
                Some(colon) => format!("{}:{MASK}{host}", &userinfo[..colon]),
                None => authority.to_string(),
            }
        }
        None => authority.to_string(),
    }
}

/// `/live/<user>/<password>/...` → mask the password segment.
fn redact_path(path: &str) -> String {
    let segments: Vec<&str> = path.split('/').collect();
    // segments[0] is "" because the path starts with '/'.
    if segments.len() >= 4
        && XTREAM_PATH_KINDS.contains(&segments[1].to_ascii_lowercase().as_str())
        && !segments[2].is_empty()
        && !segments[3].is_empty()
    {
        let mut owned: Vec<String> = segments.iter().map(|s| s.to_string()).collect();
        owned[3] = MASK.to_string();
        return owned.join("/");
    }
    path.to_string()
}

fn redact_query(query: &str) -> String {
    query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((k, v))
                if !v.is_empty() && SECRET_KEYS.contains(&k.to_ascii_lowercase().as_str()) =>
            {
                format!("{k}={MASK}")
            }
            _ => pair.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// Replace every occurrence of a secret from `url` inside `text` (e.g. an error
/// message that embeds the request URL).
pub fn redact_in_text(text: &str, url: &str) -> String {
    let mut out = text.replace(url, &redact_url(url));
    for secret in secrets_in(url) {
        if secret.len() >= 3 {
            out = out.replace(&secret, MASK);
        }
    }
    out
}

/// Hides the secrets of one playlist everywhere: in its channel URLs (e.g.
/// Xtream's `http://host/<user>/<password>/123`, which `redact_url` can't
/// recognise on its own) and in free text such as error messages.
#[derive(Debug, Default, Clone)]
pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    pub fn for_playlist(playlist_url: &str) -> Self {
        // Local paths can carry a query string too; give them a scheme so
        // the URL parser looks at it.
        let as_url = if playlist_url.contains("://") {
            playlist_url.to_string()
        } else {
            format!("file://{playlist_url}")
        };
        let mut secrets: Vec<String> = secrets_in(&as_url)
            .into_iter()
            .filter(|s| s.len() >= 3)
            .collect();
        // Replace longer secrets first so one can't be a prefix of another.
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Self { secrets }
    }

    /// A redactor that knows the secrets of all these URLs.
    pub fn for_urls<'a>(urls: impl IntoIterator<Item = &'a str>) -> Self {
        let mut secrets: Vec<String> = urls
            .into_iter()
            .flat_map(|u| Self::for_playlist(u).secrets)
            .collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        secrets.dedup();
        Self { secrets }
    }

    pub fn text(&self, text: &str) -> String {
        self.secrets
            .iter()
            .fold(text.to_string(), |acc, s| acc.replace(s.as_str(), MASK))
    }

    pub fn url(&self, url: &str) -> String {
        self.text(&redact_url(url))
    }
}

fn secrets_in(url: &str) -> Vec<String> {
    let redacted = redact_url(url);
    if redacted == url {
        return Vec::new();
    }
    // Walk both strings: every place they differ is a secret in `url`.
    let mut secrets = Vec::new();
    let (a, b) = (url.as_bytes(), redacted.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            i += 1;
            j += 1;
            continue;
        }
        // b[j..] starts with MASK; the secret in `a` runs until the next char
        // that follows MASK in `b`.
        j += MASK.len();
        let stop = b.get(j).copied();
        let start = i;
        while i < a.len() && Some(a[i]) != stop {
            i += 1;
        }
        secrets.push(String::from_utf8_lossy(&a[start..i]).into_owned());
    }
    secrets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xtream_query_password_is_masked() {
        let url = "http://tv.example.com:8080/get.php?username=stan&password=hunter2&type=m3u_plus";
        assert_eq!(
            redact_url(url),
            "http://tv.example.com:8080/get.php?username=stan&password=*****&type=m3u_plus"
        );
    }

    #[test]
    fn userinfo_password_is_masked() {
        assert_eq!(
            redact_url("https://bob:s3cret@example.com/list.m3u"),
            "https://bob:*****@example.com/list.m3u"
        );
    }

    #[test]
    fn userinfo_without_password_is_kept() {
        let url = "https://bob@example.com/list.m3u";
        assert_eq!(redact_url(url), url);
    }

    #[test]
    fn xtream_path_password_is_masked() {
        assert_eq!(
            redact_url("http://host:80/live/stan/hunter2/1234.ts"),
            "http://host:80/live/stan/*****/1234.ts"
        );
    }

    #[test]
    fn token_and_key_params_are_masked() {
        assert_eq!(
            redact_url("https://h/x.m3u?token=abc&KEY=def&q=1"),
            "https://h/x.m3u?token=*****&KEY=*****&q=1"
        );
    }

    #[test]
    fn plain_url_is_unchanged() {
        let url = "https://iptv-org.github.io/iptv/index.m3u";
        assert_eq!(redact_url(url), url);
    }

    #[test]
    fn local_path_is_unchanged() {
        assert_eq!(redact_url("/home/me/list.m3u"), "/home/me/list.m3u");
    }

    #[test]
    fn fragment_is_preserved() {
        assert_eq!(
            redact_url("http://h/a?password=x#frag"),
            "http://h/a?password=*****#frag"
        );
    }

    #[test]
    fn redactor_hides_playlist_password_in_channel_urls() {
        let r = Redactor::for_playlist("http://h/get.php?username=stan&password=hunter2");
        assert_eq!(
            r.url("http://h:80/stan/hunter2/123"),
            "http://h:80/stan/*****/123"
        );
    }

    #[test]
    fn redactor_for_stream_url_hides_its_own_password() {
        let url = "http://h/live/stan/s3cretPw/1144337691.m3u8";
        let r = Redactor::for_urls([url]);
        assert!(!r.url(url).contains("s3cretPw"));
        assert!(!r.text(&format!("Channel {url}")).contains("s3cretPw"));
    }

    #[test]
    fn redactor_uses_saved_playlist_secrets_for_unknown_url_shapes() {
        // `/user/pass/id` has no recognisable shape on its own.
        let r = Redactor::for_urls([
            "http://h/user/s3cretPw/123",
            "http://h/get.php?username=user&password=s3cretPw",
        ]);
        assert_eq!(
            r.url("http://h/user/s3cretPw/123"),
            "http://h/user/*****/123"
        );
    }

    #[test]
    fn redact_in_text_hides_secret_in_error_message() {
        let url = "http://h/get.php?username=u&password=hunter2";
        let msg = format!("error sending request for url ({url}): timed out (hunter2)");
        let out = redact_in_text(&msg, url);
        assert!(!out.contains("hunter2"), "{out}");
        assert!(out.contains("password=*****"));
    }
}

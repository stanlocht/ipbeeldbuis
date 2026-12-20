//! Xtream Codes account info: how many of the account's connections are in
//! use. Shared accounts often allow only one or two streams at a time, and a
//! full account makes playback or casting fail in confusing ways.

use crate::cast_probe::xtream_parts;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    /// `http://host:port`
    pub base: String,
    pub user: String,
    pub pass: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Connections {
    pub active: u32,
    pub max: u32,
}

impl Connections {
    pub fn is_full(&self) -> bool {
        self.max > 0 && self.active >= self.max
    }
}

/// Find the account from the playlist URL (`…/get.php?username=…&password=…`)
/// or, failing that, from an Xtream channel link (`…/user/pass/123`).
pub fn account_for(playlist_url: &str, channel_url: &str) -> Option<Account> {
    from_playlist_url(playlist_url).or_else(|| {
        let (base, user, pass, _, _) = xtream_parts(channel_url)?;
        Some(Account { base, user, pass })
    })
}

fn from_playlist_url(url: &str) -> Option<Account> {
    let scheme_end = url.find("://")? + 3;
    let path_start = scheme_end + url[scheme_end..].find('/')?;
    let (path, query) = url[path_start..].split_once('?')?;
    if !path.ends_with(".php") {
        return None;
    }
    let param = |key: &str| {
        query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.to_string())
    };
    Some(Account {
        base: url[..path_start].to_string(),
        user: param("username")?,
        pass: param("password")?,
    })
}

/// Ask the provider how many connections are in use. `None` if the provider
/// doesn't answer (not every server has the Xtream API).
pub fn connections(account: &Account) -> Option<Connections> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let url = reqwest::Url::parse_with_params(
        &format!("{}/player_api.php", account.base),
        &[
            ("username", account.user.as_str()),
            ("password", account.pass.as_str()),
        ],
    )
    .ok()?;
    let text = client.get(url).send().ok()?.text().ok()?;
    let body: serde_json::Value = serde_json::from_str(&text).ok()?;
    parse_connections(&body)
}

fn parse_connections(body: &serde_json::Value) -> Option<Connections> {
    let info = body.get("user_info")?;
    // Providers send these as strings or numbers.
    let num = |key: &str| -> Option<u32> {
        match info.get(key)? {
            serde_json::Value::String(s) => s.trim().parse().ok(),
            serde_json::Value::Number(n) => n.as_u64().map(|n| n as u32),
            _ => None,
        }
    };
    Some(Connections {
        active: num("active_cons")?,
        max: num("max_connections")?,
    })
}

/// Warning text when the account is full, e.g. before playing or casting.
pub fn full_warning(c: Connections) -> String {
    format!(
        "Your IPTV account is using {} of its {} connections, so someone else \
         (or another device) is probably watching. The provider will likely refuse \
         another stream until one stops.",
        c.active, c.max
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_from_get_php_playlist() {
        let a = account_for(
            "http://s1.example.xyz:8080/get.php?username=bob&password=pw&type=m3u_plus",
            "",
        )
        .unwrap();
        assert_eq!(a.base, "http://s1.example.xyz:8080");
        assert_eq!((a.user.as_str(), a.pass.as_str()), ("bob", "pw"));
    }

    #[test]
    fn account_from_channel_link_when_playlist_is_not_xtream() {
        let a = account_for("/home/me/list.m3u", "http://h/bob/pw/123").unwrap();
        assert_eq!((a.base.as_str(), a.user.as_str()), ("http://h", "bob"));
    }

    #[test]
    fn no_account_for_plain_playlists() {
        assert_eq!(
            account_for(
                "https://iptv-org.github.io/iptv/index.m3u",
                "https://cdn.example/live/stream.m3u8"
            ),
            None
        );
    }

    #[test]
    fn parses_string_and_number_counts() {
        let body = serde_json::json!({"user_info": {"active_cons": "2", "max_connections": 2}});
        let c = parse_connections(&body).unwrap();
        assert_eq!(c, Connections { active: 2, max: 2 });
        assert!(c.is_full());
        let body = serde_json::json!({"user_info": {"active_cons": 1, "max_connections": "2"}});
        assert!(!parse_connections(&body).unwrap().is_full());
    }

    #[test]
    fn missing_user_info_is_none() {
        assert_eq!(parse_connections(&serde_json::json!({"x": 1})), None);
    }
}

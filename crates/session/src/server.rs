//! A Teams-compatible server that stands in for Microsoft on BrowserOS.
//!
//! The BrowserOS build never talks to Microsoft. Every request that would go to a Microsoft host
//! keeps its path and query and goes to one base URL instead, `TEAMS_SERVER` (default
//! [`DEFAULT_SERVER`]). There is no sign-in: [`ServerTransport`] stands where the signed-in web app
//! would be and hands out a placeholder bearer, which the server accepts without checking.

use serde_json::{Value, json};
use url::Url;

use crate::app::App;
use crate::error::Result;
use crate::events::TabChannel;
use crate::transport::{BoxFuture, Diagnosis, OpenedTab, Transport};
use crate::trusted_url::{HostRule, MICROSOFT_HOSTS};

pub const DEFAULT_SERVER: &str = "http://127.0.0.1:8100";
pub const SERVER_ENV: &str = "TEAMS_SERVER";

/// The server's base URL, without a trailing slash.
pub fn base() -> String {
    std::env::var(SERVER_ENV)
        .ok()
        .filter(|value| Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https")))
        .unwrap_or_else(|| DEFAULT_SERVER.to_owned())
        .trim_end_matches('/')
        .to_owned()
}

/// `url` moved onto the server when it names a Microsoft host; any other URL is returned as is.
/// `ws`/`wss` URLs move to the server's websocket scheme.
pub fn redirect(url: &str) -> String {
    redirect_to(url, &base())
}

fn redirect_to(raw: &str, base: &str) -> String {
    let (Ok(url), Ok(server)) = (Url::parse(raw), Url::parse(base)) else {
        return raw.to_owned();
    };
    let microsoft = url
        .host_str()
        .is_some_and(|host| MICROSOFT_HOSTS.iter().any(|rule| allows(*rule, host)));
    if !microsoft {
        return raw.to_owned();
    }
    let scheme = match (url.scheme(), server.scheme()) {
        ("ws" | "wss", "https") => "wss",
        ("ws" | "wss", _) => "ws",
        (_, scheme) => scheme,
    };
    let authority = &base[server.scheme().len() + 3..];
    let mut moved = format!("{scheme}://{authority}{}", url.path());
    if let Some(query) = url.query() {
        moved.push('?');
        moved.push_str(query);
    }
    moved
}

fn allows(rule: HostRule, host: &str) -> bool {
    match rule {
        HostRule::Exact(name) => host == name,
        HostRule::Domain(domain) => {
            host == domain
                || host
                    .strip_suffix(domain)
                    .is_some_and(|prefix| prefix.len() > 1 && prefix.ends_with('.'))
        }
    }
}

/// Host and port of the server, for opening the push socket.
pub fn address() -> (String, u16) {
    let url = Url::parse(&base()).expect("base() is a valid URL");
    let host = socket_host(&url);
    let port = url.port_or_known_default().unwrap_or(80);
    (host, port)
}

/// The host of `url` as a socket address takes it: an IPv6 literal is bracketed in a URL but
/// not in a socket address.
fn socket_host(url: &Url) -> String {
    match url.host() {
        Some(url::Host::Ipv6(address)) => address.to_string(),
        Some(host) => host.to_string(),
        None => "127.0.0.1".to_owned(),
    }
}

/// A short, stable tag of the server this process talks to, so that windows for different
/// servers are different instances: a second launch for the same server joins the open
/// window, one for another server opens its own.
pub fn instance_tag() -> String {
    // FNV-1a: stable across builds and runs, unlike the std hasher.
    let hash = base()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    format!("{hash:016x}")
}

/// A placeholder bearer: a JWT whose only claim is an expiry a day ahead. Nothing checks the signature.
pub fn placeholder_token() -> String {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
        + 86_400;
    format!(
        "{}.{}.server",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(json!({"exp": exp}).to_string())
    )
}

/// Stands in for the signed-in Teams web app: every script it is asked to run answers with
/// [`placeholder_token`], which is what the token script returns.
pub struct ServerTransport;

impl Transport for ServerTransport {
    fn check(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn open(&self, app: App, _with_events: bool) -> BoxFuture<'_, Result<Option<OpenedTab>>> {
        Box::pin(async move {
            if app != App::Teams {
                return Ok(None);
            }
            let TabChannel {
                control,
                mut commands,
                ..
            } = TabChannel::new(false);
            tokio::spawn(async move {
                while let Some(command) = commands.recv().await {
                    let answer = if command.method == "Runtime.evaluate" {
                        json!({"result": {"value": Value::String(placeholder_token())}})
                    } else {
                        json!({})
                    };
                    command.respond(Ok(answer));
                }
            });
            Ok(Some((control, None)))
        })
    }

    fn wake(&self, _app: App) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn diagnose(&self) -> BoxFuture<'_, Result<Diagnosis>> {
        Box::pin(async {
            Ok(Diagnosis {
                login_pending: false,
                app_tab_open: true,
            })
        })
    }

    fn supports_cdp(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microsoft_urls_move_onto_the_server() {
        let base = "http://127.0.0.1:8100";
        assert_eq!(
            redirect_to(
                "https://teams.cloud.microsoft/api/chatsvc/emea/v1/users/ME/conversations?view=msnp24Equivalent",
                base
            ),
            "http://127.0.0.1:8100/api/chatsvc/emea/v1/users/ME/conversations?view=msnp24Equivalent"
        );
        assert_eq!(
            redirect_to("https://graph.microsoft.com/v1.0/me?$select=id", base),
            "http://127.0.0.1:8100/v1.0/me?$select=id"
        );
        assert_eq!(
            redirect_to("wss://go-eu.trouter.teams.microsoft.com/v4/c?tc=1", base),
            "ws://127.0.0.1:8100/v4/c?tc=1"
        );
    }

    #[test]
    fn other_hosts_are_left_alone() {
        let url = "https://media0.giphy.com/x.gif";
        assert_eq!(redirect_to(url, "http://127.0.0.1:8100"), url);
    }

    #[test]
    fn the_placeholder_token_carries_an_expiry() {
        let token = placeholder_token();
        assert_eq!(token.split('.').count(), 3);
    }

    #[test]
    fn socket_host_unbrackets_ipv6() {
        assert_eq!(
            socket_host(&Url::parse("http://[::1]:8100").unwrap()),
            "::1"
        );
        assert_eq!(
            socket_host(&Url::parse("http://127.0.0.1:8100").unwrap()),
            "127.0.0.1"
        );
        assert_eq!(
            socket_host(&Url::parse("http://teams.local:8100").unwrap()),
            "teams.local"
        );
    }
}

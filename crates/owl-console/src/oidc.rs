//! Browser login against Keycloak.
//!
//! Authorization code flow with PKCE. The access token lands in an HttpOnly
//! cookie and is forwarded to the MCP servers; the console never mints a
//! token of its own and never holds an authority the logged-in human lacks.
//!
//! Demo-grade session handling: the cookie *is* the token. A real deployment
//! would keep a server-side session and hand the browser an opaque id. The
//! README says so.

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Redirect, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use crate::Console;

pub const SESSION_COOKIE: &str = "owl_session";
const VERIFIER_COOKIE: &str = "owl_pkce";

pub struct Oidc {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    /// Set `Secure` on cookies. On by default; a plain-HTTP laptop run needs
    /// it off, and says so in the log.
    pub secure_cookies: bool,
    /// Lets the console be opened locally with a token minted by hand.
    pub dev_token: Option<String>,
}

impl Oidc {
    pub fn from_env() -> anyhow::Result<Self> {
        let issuer = std::env::var("OWL_OIDC_ISSUER")
            .unwrap_or_else(|_| "https://keycloak/realms/owl".to_string());
        let secure_cookies = std::env::var("OWL_INSECURE_COOKIES").is_err();
        if !secure_cookies {
            tracing::warn!("OWL_INSECURE_COOKIES is set: session cookies are not Secure");
        }
        let dev_token = std::env::var("OWL_CONSOLE_DEV_TOKEN").ok().filter(|t| !t.is_empty());
        if dev_token.is_some() {
            tracing::warn!(
                "OWL_CONSOLE_DEV_TOKEN is set: every request runs as that token and no one logs \
                 in. Local use only."
            );
        }
        Ok(Self {
            client_id: std::env::var("OWL_OIDC_CLIENT_ID")
                .unwrap_or_else(|_| "owl-console".to_string()),
            client_secret: std::env::var("OWL_OIDC_CLIENT_SECRET").ok().filter(|s| !s.is_empty()),
            redirect_uri: std::env::var("OWL_OIDC_REDIRECT_URI")
                .unwrap_or_else(|_| "http://localhost:8070/callback".to_string()),
            issuer,
            secure_cookies,
            dev_token,
        })
    }

    fn authorize_url(&self, challenge: &str, state: &str) -> String {
        format!(
            "{}/protocol/openid-connect/auth?response_type=code&client_id={}&redirect_uri={}\
             &scope=openid&code_challenge={challenge}&code_challenge_method=S256&state={state}",
            self.issuer,
            urlencode(&self.client_id),
            urlencode(&self.redirect_uri),
        )
    }

    fn token_url(&self) -> String {
        format!("{}/protocol/openid-connect/token", self.issuer)
    }

    fn cookie(&self, name: &str, value: &str, max_age: i64) -> String {
        let secure = if self.secure_cookies { "; Secure" } else { "" };
        format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax{secure}; Max-Age={max_age}")
    }
}

fn urlencode(raw: &str) -> String {
    raw.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// A URL-safe random string, used for the PKCE verifier and the state.
fn random_token() -> String {
    URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes())
        + &URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes())
}

/// RFC 7636 S256: base64url(SHA-256(verifier)), no padding.
fn s256(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(h.finalize())
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

/// The bearer token for this request: the session cookie, or the dev token.
pub fn token_for(console: &Console, headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, SESSION_COOKIE).or_else(|| console.oidc.dev_token.clone())
}

pub async fn login(State(console): State<Console>) -> Response {
    let verifier = random_token();
    let challenge = s256(&verifier);
    let state = random_token();
    // The verifier and the state ride in one short-lived cookie, so the
    // callback can check both without server-side session storage.
    let stash = format!("{verifier}.{state}");

    (
        [(
            header::SET_COOKIE,
            console.oidc.cookie(VERIFIER_COOKIE, &stash, 600),
        )],
        Redirect::to(&console.oidc.authorize_url(&challenge, &state)),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

pub async fn callback(
    State(console): State<Console>,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    if let Some(error) = q.error {
        let detail = q.error_description.unwrap_or_default();
        return (StatusCode::BAD_REQUEST, format!("login failed: {error} {detail}")).into_response();
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return (StatusCode::BAD_REQUEST, "callback is missing code or state").into_response();
    };
    let Some((verifier, expected_state)) =
        cookie_value(&headers, VERIFIER_COOKIE).and_then(|s| {
            s.split_once('.').map(|(v, st)| (v.to_string(), st.to_string()))
        })
    else {
        return (StatusCode::BAD_REQUEST, "no login in progress; start at /login").into_response();
    };
    // CSRF: the state that comes back must be the one that went out.
    if state != expected_state {
        return (StatusCode::BAD_REQUEST, "state mismatch; start again at /login").into_response();
    }

    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code),
        ("redirect_uri", console.oidc.redirect_uri.clone()),
        ("client_id", console.oidc.client_id.clone()),
        ("code_verifier", verifier),
    ];
    if let Some(secret) = &console.oidc.client_secret {
        form.push(("client_secret", secret.clone()));
    }

    #[derive(Deserialize)]
    struct TokenResponse {
        access_token: String,
        #[serde(default)]
        expires_in: Option<i64>,
    }

    let response = console
        .http
        .post(console.oidc.token_url())
        .form(&form)
        .send()
        .await;
    let tokens: TokenResponse = match response {
        Ok(r) if r.status().is_success() => match r.json().await {
            Ok(t) => t,
            Err(e) => {
                tracing::error!(error = %e, "token response was not JSON");
                return (StatusCode::BAD_GATEWAY, "the identity provider sent something unexpected")
                    .into_response();
            }
        },
        Ok(r) => {
            let status = r.status();
            // The body can carry client detail; log it, do not show it.
            let body = r.text().await.unwrap_or_default();
            tracing::error!(%status, %body, "token exchange failed");
            return (StatusCode::UNAUTHORIZED, "the identity provider refused the login")
                .into_response();
        }
        Err(e) => {
            tracing::error!(error = %e, "could not reach the identity provider");
            return (StatusCode::BAD_GATEWAY, "could not reach the identity provider")
                .into_response();
        }
    };

    let max_age = tokens.expires_in.unwrap_or(900).clamp(60, 36_000);
    // AppendHeaders, NOT a plain array.
    //
    // An array of header pairs OVERWRITES same-named headers, so of the
    // two Set-Cookie lines below only the last one was ever sent -- the
    // PKCE clear. The session cookie was dropped on the floor on every
    // single login, the redirect to / looked perfectly healthy, and the
    // console then answered 401 on /api/me with nothing in its log,
    // because none of its error paths had been taken. Nobody had ever
    // signed in to this console.
    (
        AppendHeaders([
            (
                header::SET_COOKIE,
                console.oidc.cookie(SESSION_COOKIE, &tokens.access_token, max_age),
            ),
            (header::SET_COOKIE, console.oidc.cookie(VERIFIER_COOKIE, "", 0)),
        ]),
        Redirect::to("/"),
    )
        .into_response()
}

pub async fn logout(State(console): State<Console>) -> Response {
    (
        [(
            header::SET_COOKIE,
            console.oidc.cookie(SESSION_COOKIE, "", 0),
        )],
        Redirect::to("/"),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pkce_challenge_is_the_rfc_7636_s256_of_the_verifier() {
        // RFC 7636 appendix B's worked example.
        assert_eq!(
            s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn two_verifiers_are_never_the_same() {
        assert_ne!(random_token(), random_token());
    }

    #[test]
    fn cookies_are_http_only_and_secure_by_default() {
        let oidc = Oidc {
            issuer: "https://kc/realms/owl".into(),
            client_id: "owl-console".into(),
            client_secret: None,
            redirect_uri: "https://console/callback".into(),
            secure_cookies: true,
            dev_token: None,
        };
        let c = oidc.cookie(SESSION_COOKIE, "t", 900);
        assert!(c.contains("HttpOnly") && c.contains("Secure") && c.contains("SameSite=Lax"));
    }

    #[test]
    fn a_cookie_header_is_parsed_by_name() {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, "a=1; owl_session=tok.en.sig; b=2".parse().unwrap());
        assert_eq!(cookie_value(&h, SESSION_COOKIE).as_deref(), Some("tok.en.sig"));
        assert_eq!(cookie_value(&h, "missing"), None);
    }

    #[test]
    fn the_authorize_url_carries_pkce_and_state() {
        let oidc = Oidc {
            issuer: "https://kc/realms/owl".into(),
            client_id: "owl-console".into(),
            client_secret: None,
            redirect_uri: "https://console/callback".into(),
            secure_cookies: true,
            dev_token: None,
        };
        let url = oidc.authorize_url("chal", "st");
        assert!(url.contains("code_challenge=chal"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("state=st"));
        assert!(url.contains("redirect_uri=https%3A%2F%2Fconsole%2Fcallback"));
    }

    /// The callback must send TWO Set-Cookie headers.
    ///
    /// An array of header pairs overwrites same-named headers, so the
    /// first version of this sent only the PKCE clear and silently
    /// dropped the session. Every login looked fine and nobody was ever
    /// signed in. This pins the idiom rather than the symptom.
    #[test]
    fn the_callback_sends_both_cookies() {
        let response = (
            AppendHeaders([
                (header::SET_COOKIE, "owl_session=t; Path=/".to_string()),
                (header::SET_COOKIE, "owl_pkce=; Path=/; Max-Age=0".to_string()),
            ]),
            Redirect::to("/"),
        )
            .into_response();
        let cookies: Vec<_> = response.headers().get_all(header::SET_COOKIE).iter().collect();
        assert_eq!(cookies.len(), 2, "both cookies must survive: {cookies:?}");
    }
}

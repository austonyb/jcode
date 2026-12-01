//! Sign in with Vercel for the Vercel AI Gateway.
//!
//! The gateway accepts a Vercel OAuth access token as a bearer credential when
//! the request names the billing team in `x-vercel-ai-gateway-team`. Token Pass
//! credit then applies the same way it does for API keys.
//!
//! Vercel's authorization server (`https://vercel.com`) supports open dynamic
//! client registration for loopback redirect URIs, so Jcode registers a public
//! (secretless) client per login and runs the standard authorization-code flow
//! with PKCE on `http://127.0.0.1:<port>/callback`. The client id is stored with
//! the tokens because refresh grants must use the client that issued them.
//!
//! Credential precedence for the `vercel-ai-gateway` profile:
//! `AI_GATEWAY_API_KEY` in the process environment, then this login, then the
//! key saved in `vercel-ai-gateway.env`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const PROFILE_ID: &str = "vercel-ai-gateway";
pub const API_KEY_ENV: &str = "AI_GATEWAY_API_KEY";
pub const ENV_FILE: &str = "vercel-ai-gateway.env";
pub const CREDENTIAL_FILE: &str = "vercel-oauth.json";
pub const TEAM_HEADER: &str = "x-vercel-ai-gateway-team";
/// Optional team override (id or slug) for login and requests.
pub const TEAM_ENV: &str = "JCODE_VERCEL_TEAM";

const REGISTER_URL: &str = "https://api.vercel.com/login/oauth/register";
const AUTHORIZE_URL: &str = "https://vercel.com/oauth/authorize";
const TOKEN_URL: &str = "https://api.vercel.com/login/oauth/token";
const REVOKE_URL: &str = "https://api.vercel.com/login/oauth/token/revoke";
const TEAMS_URL: &str = "https://api.vercel.com/v2/teams";
const USER_URL: &str = "https://api.vercel.com/v2/user";
const SCOPE: &str = "openid offline_access";
const CLIENT_NAME: &str = "jcode";
const EXPIRY_SKEW_SECS: i64 = 120;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VercelCredential {
    pub client_id: String,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Unix seconds.
    pub expires_at: i64,
    pub team_id: String,
    #[serde(default)]
    pub team_slug: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
}

impl VercelCredential {
    pub fn needs_refresh_at(&self, now: i64) -> bool {
        self.expires_at <= now + EXPIRY_SKEW_SECS
    }

    pub fn team_label(&self) -> &str {
        self.team_slug.as_deref().unwrap_or(&self.team_id)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct VercelTeam {
    pub id: String,
    pub slug: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
}

pub fn credential_path() -> Result<PathBuf> {
    Ok(crate::storage::app_config_dir()?.join(CREDENTIAL_FILE))
}

pub fn load_credential() -> Option<VercelCredential> {
    let bytes = std::fs::read(credential_path().ok()?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn has_login() -> bool {
    load_credential().is_some()
}

pub fn save_credential(credential: &VercelCredential) -> Result<()> {
    let path = credential_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(credential)?)?;
    crate::platform::set_permissions_owner_only(&temporary)?;
    std::fs::rename(&temporary, &path)?;
    Ok(())
}

/// Remove the stored login and best-effort revoke its refresh token.
pub async fn logout() -> Result<bool> {
    let Some(credential) = load_credential() else {
        return Ok(false);
    };
    if let Some(refresh) = credential.refresh_token.as_deref() {
        let _ = crate::provider::shared_http_client()
            .post(REVOKE_URL)
            .form(&[
                ("token", refresh),
                ("client_id", credential.client_id.as_str()),
            ])
            .send()
            .await;
    }
    std::fs::remove_file(credential_path()?)?;
    Ok(true)
}

/// Remove the stored login without network access.
pub fn clear_login() -> Result<bool> {
    let path = credential_path()?;
    if path.exists() {
        std::fs::remove_file(path)?;
        return Ok(true);
    }
    Ok(false)
}

/// Whether requests for the given key slot should use the Vercel login.
///
/// True only for the Vercel AI Gateway slot, when no `AI_GATEWAY_API_KEY` is
/// exported in the process environment and a login is stored.
pub fn login_applies_to(key_name: &str, env_file: &str) -> bool {
    key_name == API_KEY_ENV && env_file == ENV_FILE && !env_key_exported() && has_login()
}

fn env_key_exported() -> bool {
    std::env::var(API_KEY_ENV)
        .ok()
        .is_some_and(|value| !value.trim().is_empty())
}

fn env_team_override() -> Option<String> {
    std::env::var(TEAM_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Bearer token and team for a gateway request, refreshing first when the
/// access token is near expiry or `force_refresh` is set.
pub async fn bearer_and_team(force_refresh: bool) -> Result<(String, String)> {
    let mut credential = load_credential().context(
        "No Vercel sign-in found. Run `jcode login --provider vercel` to sign in with Vercel.",
    )?;
    if force_refresh || credential.needs_refresh_at(chrono::Utc::now().timestamp()) {
        credential = refresh(&credential).await?;
    }
    let team = env_team_override().unwrap_or_else(|| credential.team_id.clone());
    Ok((credential.access_token, team))
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

#[derive(Deserialize)]
struct OAuthError {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

fn describe_error(status: reqwest::StatusCode, body: &[u8]) -> String {
    serde_json::from_slice::<OAuthError>(body)
        .ok()
        .and_then(|error| error.error_description.or(error.error))
        .unwrap_or_else(|| {
            let text = String::from_utf8_lossy(body);
            format!("{status}: {}", text.chars().take(300).collect::<String>())
        })
}

async fn refresh(credential: &VercelCredential) -> Result<VercelCredential> {
    let refresh_token = credential.refresh_token.as_deref().context(
        "Vercel sign-in expired and has no refresh token. Run `jcode login --provider vercel`.",
    )?;
    let response = crate::provider::shared_http_client()
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", credential.client_id.as_str()),
        ])
        .send()
        .await
        .context("Vercel token refresh request failed")?;
    let status = response.status();
    let body = response.bytes().await?;
    if !status.is_success() {
        bail!(
            "Vercel token refresh failed: {}. Run `jcode login --provider vercel`.",
            describe_error(status, &body)
        );
    }
    let tokens: TokenResponse =
        serde_json::from_slice(&body).context("Malformed Vercel token refresh response")?;
    let mut updated = credential.clone();
    updated.access_token = tokens.access_token;
    if tokens.refresh_token.is_some() {
        updated.refresh_token = tokens.refresh_token;
    }
    updated.expires_at = chrono::Utc::now().timestamp() + tokens.expires_in.unwrap_or(3600);
    save_credential(&updated)?;
    Ok(updated)
}

/// A login in progress: the browser URL plus the state needed to finish.
pub struct PendingVercelLogin {
    pub authorize_url: String,
    client_id: String,
    redirect_uri: String,
    verifier: String,
    state: String,
    listener: tokio::net::TcpListener,
}

/// Register a loopback client and build the authorization URL.
pub async fn begin_login() -> Result<PendingVercelLogin> {
    let listener = crate::auth::oauth::bind_callback_listener(0)
        .context("Could not open a local port for the Vercel sign-in callback")?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let client_id = register_client(&redirect_uri).await?;
    let (verifier, challenge) = crate::auth::oauth::generate_pkce_public();
    let state = crate::auth::oauth::generate_state_public();
    let authorize_url = authorize_url(&client_id, &redirect_uri, &challenge, &state);
    Ok(PendingVercelLogin {
        authorize_url,
        client_id,
        redirect_uri,
        verifier,
        state,
        listener,
    })
}

pub fn authorize_url(client_id: &str, redirect_uri: &str, challenge: &str, state: &str) -> String {
    let mut url = url::Url::parse(AUTHORIZE_URL).expect("static Vercel authorize URL");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", SCOPE)
        .append_pair("state", state)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256");
    url.to_string()
}

async fn register_client(redirect_uri: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Registration {
        client_id: String,
    }
    let response = crate::provider::shared_http_client()
        .post(REGISTER_URL)
        .json(&serde_json::json!({
            "client_name": CLIENT_NAME,
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        }))
        .send()
        .await
        .context("Vercel OAuth client registration request failed")?;
    let status = response.status();
    let body = response.bytes().await?;
    if !status.is_success() {
        bail!(
            "Vercel OAuth client registration failed: {}",
            describe_error(status, &body)
        );
    }
    Ok(serde_json::from_slice::<Registration>(&body)
        .context("Malformed Vercel client registration response")?
        .client_id)
}

impl PendingVercelLogin {
    /// Wait for the browser callback, exchange the code, choose the team, and
    /// save the login. `team_hint` (id or slug) overrides automatic selection.
    pub async fn finish(self, team_hint: Option<&str>) -> Result<VercelCredential> {
        let code = tokio::time::timeout(
            std::time::Duration::from_secs(600),
            crate::auth::oauth::wait_for_callback_async_on_listener(self.listener, &self.state),
        )
        .await
        .context("Timed out waiting for Vercel sign-in approval")??;
        let response = crate::provider::shared_http_client()
            .post(TOKEN_URL)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", self.redirect_uri.as_str()),
                ("client_id", self.client_id.as_str()),
                ("code_verifier", self.verifier.as_str()),
            ])
            .send()
            .await
            .context("Vercel token exchange request failed")?;
        let status = response.status();
        let body = response.bytes().await?;
        if !status.is_success() {
            bail!(
                "Vercel token exchange failed: {}",
                describe_error(status, &body)
            );
        }
        let tokens: TokenResponse =
            serde_json::from_slice(&body).context("Malformed Vercel token response")?;

        let teams = list_teams(&tokens.access_token).await.unwrap_or_default();
        let (default_team, username) = fetch_user(&tokens.access_token).await.unwrap_or_default();
        let hint = team_hint.map(str::to_string).or_else(env_team_override);
        let team = choose_team(&teams, hint.as_deref(), default_team.as_deref())
            .context("Your Vercel account has no teams available for AI Gateway")?;

        let credential = VercelCredential {
            client_id: self.client_id,
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires_at: chrono::Utc::now().timestamp() + tokens.expires_in.unwrap_or(3600),
            team_id: team.0,
            team_slug: team.1,
            username,
        };
        save_credential(&credential)?;
        Ok(credential)
    }
}

pub async fn list_teams(access_token: &str) -> Result<Vec<VercelTeam>> {
    #[derive(Deserialize)]
    struct Billing {
        #[serde(default)]
        plan: Option<String>,
    }
    #[derive(Deserialize)]
    struct RawTeam {
        id: String,
        slug: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        billing: Option<Billing>,
    }
    #[derive(Deserialize)]
    struct Teams {
        teams: Vec<RawTeam>,
    }
    let teams: Teams = crate::provider::shared_http_client()
        .get(TEAMS_URL)
        .bearer_auth(access_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(teams
        .teams
        .into_iter()
        .map(|team| VercelTeam {
            id: team.id,
            slug: team.slug,
            name: team.name,
            plan: team.billing.and_then(|billing| billing.plan),
        })
        .collect())
}

async fn fetch_user(access_token: &str) -> Result<(Option<String>, Option<String>)> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct User {
        #[serde(default)]
        default_team_id: Option<String>,
        #[serde(default)]
        username: Option<String>,
    }
    #[derive(Deserialize)]
    struct Wrapper {
        user: User,
    }
    let wrapper: Wrapper = crate::provider::shared_http_client()
        .get(USER_URL)
        .bearer_auth(access_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok((wrapper.user.default_team_id, wrapper.user.username))
}

/// Pick the team requests bill to: an explicit id/slug hint, otherwise the
/// only team, otherwise the first paid (Pro/Enterprise) team since Token Pass
/// requires Pro, otherwise the account's default team.
pub fn choose_team(
    teams: &[VercelTeam],
    hint: Option<&str>,
    default_team: Option<&str>,
) -> Option<(String, Option<String>)> {
    let pick = |team: &VercelTeam| (team.id.clone(), Some(team.slug.clone()));
    if let Some(hint) = hint.map(str::trim).filter(|hint| !hint.is_empty()) {
        return Some(
            teams
                .iter()
                .find(|team| team.id == hint || team.slug.eq_ignore_ascii_case(hint))
                .map(pick)
                .unwrap_or_else(|| (hint.to_string(), None)),
        );
    }
    if teams.len() == 1 {
        return teams.first().map(pick);
    }
    let paid = teams.iter().find(|team| {
        team.plan
            .as_deref()
            .is_some_and(|plan| matches!(plan, "pro" | "enterprise"))
    });
    if let Some(team) = paid {
        return Some(pick(team));
    }
    if let Some(default_team) = default_team {
        return Some(
            teams
                .iter()
                .find(|team| team.id == default_team)
                .map(pick)
                .unwrap_or_else(|| (default_team.to_string(), None)),
        );
    }
    teams.first().map(pick)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(id: &str, slug: &str, plan: Option<&str>) -> VercelTeam {
        VercelTeam {
            id: id.into(),
            slug: slug.into(),
            name: None,
            plan: plan.map(str::to_string),
        }
    }

    #[test]
    fn choose_team_prefers_hint_then_paid_then_default() {
        let teams = vec![
            team("team_hobby", "mine", Some("hobby")),
            team("team_pro", "work", Some("pro")),
        ];
        assert_eq!(
            choose_team(&teams, Some("mine"), Some("team_hobby"))
                .unwrap()
                .0,
            "team_hobby"
        );
        assert_eq!(
            choose_team(&teams, None, Some("team_hobby")).unwrap().0,
            "team_pro"
        );
        let hobby_only = vec![
            team("team_a", "a", Some("hobby")),
            team("team_b", "b", Some("hobby")),
        ];
        assert_eq!(
            choose_team(&hobby_only, None, Some("team_b")).unwrap().0,
            "team_b"
        );
        assert_eq!(
            choose_team(&teams, Some("team_unknown"), None).unwrap(),
            ("team_unknown".to_string(), None)
        );
        assert!(choose_team(&[], None, None).is_none());
    }

    #[test]
    fn authorize_url_carries_pkce_and_loopback_redirect() {
        let url = authorize_url("cl_x", "http://127.0.0.1:5555/callback", "chal", "st");
        assert!(url.starts_with("https://vercel.com/oauth/authorize?"));
        assert!(url.contains("client_id=cl_x"));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A5555%2Fcallback"));
        assert!(url.contains("code_challenge=chal"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("scope=openid+offline_access"));
    }

    #[test]
    fn credential_refresh_window_uses_skew() {
        let credential = VercelCredential {
            client_id: "c".into(),
            access_token: "a".into(),
            refresh_token: Some("r".into()),
            expires_at: 1_000,
            team_id: "t".into(),
            team_slug: None,
            username: None,
        };
        assert!(!credential.needs_refresh_at(1_000 - EXPIRY_SKEW_SECS - 1));
        assert!(credential.needs_refresh_at(1_000 - EXPIRY_SKEW_SECS));
        assert_eq!(credential.team_label(), "t");
    }
}

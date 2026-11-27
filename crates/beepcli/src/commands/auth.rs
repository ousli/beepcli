use std::io::{IsTerminal, Read};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use beepcli_core::oauth::{AuthorizationRequest, ClientRegistration, Loopback, Pkce, TokenResponse, random_string};
use beepcli_core::{Client, Error};
use serde::Serialize;
use url::Url;

use crate::cli::{LoginArgs, Scope};
use crate::context::Context;
use crate::token::TokenSource;

/// How long `auth login` waits for the approval in Beeper Desktop.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

pub async fn login(ctx: &Context, args: &LoginArgs) -> anyhow::Result<i32> {
    let open_browser = !args.no_browser;
    login_with(ctx, args, |url| {
        if open_browser && launch_browser(url.as_str()).is_ok() {
            eprintln!("Opening the browser to authorize beepcli. If it does not open, visit:");
        } else {
            eprintln!("Open this URL in a browser on this computer to authorize beepcli:");
        }
        eprintln!("  {url}");
        eprintln!("Then approve the request in Beeper Desktop. Waiting… (Ctrl-C to cancel)");
    })
    .await
}

async fn login_with(ctx: &Context, args: &LoginArgs, launch: impl FnOnce(&Url)) -> anyhow::Result<i32> {
    let mut scopes: Vec<&str> = Vec::new();
    for scope in &args.scope {
        let name = match scope {
            Scope::Read => "read",
            Scope::Write => "write",
        };
        if !scopes.contains(&name) {
            scopes.push(name);
        }
    }
    let token = authorize(&ctx.client, &scopes.join(" "), args.port, launch).await?;

    let info = ctx
        .client
        .with_token(Some(token.access_token.clone()))
        .token_info()
        .await
        .context("Beeper Desktop issued a token but does not accept it")?;
    let scopes: Vec<String> = info.scopes().map(str::to_owned).collect();
    ctx.store.set(ctx.store_key(), &token.access_token)?;

    if !ctx.output.is_human() {
        ctx.output.print(&serde_json::json!({
            "loggedIn": true,
            "baseUrl": ctx.client.base_url(),
            "scopes": scopes,
            "clientId": info.client_id,
            "expiresIn": token.expires_in,
        }))?;
    } else {
        println!("✓ Logged in to {}", ctx.client.base_url());
        println!("  scopes: {}", scopes.join(", "));
        if let Some(secs) = token.expires_in {
            let at = chrono::Local::now() + chrono::Duration::seconds(i64::try_from(secs).unwrap_or(i64::MAX / 1000));
            println!("  expires: {}", at.format("%Y-%m-%d %H:%M"));
        }
        println!("  token saved in the system keychain");
    }
    warn_if_env_overrides(ctx);
    Ok(0)
}

/// OAuth authorization code flow with PKCE against Beeper Desktop. `launch` shows the authorization
/// URL to the user.
async fn authorize(
    client: &Client,
    scope: &str,
    port: u16,
    launch: impl FnOnce(&Url),
) -> anyhow::Result<TokenResponse> {
    let meta = client.oauth_metadata().await?;
    let loopback = Loopback::bind(port)
        .await
        .with_context(|| format!("cannot listen on 127.0.0.1:{port} for the browser redirect"))?;
    let registration = ClientRegistration::public(
        "beepcli",
        Some(env!("CARGO_PKG_REPOSITORY")),
        loopback.redirect_uri(),
        scope,
    );
    let registered = client
        .register_oauth_client(&meta, &registration)
        .await
        .context("cannot register beepcli with Beeper Desktop")?;

    let pkce = Pkce::new()?;
    let state = random_string(16)?;
    let url = meta.authorization_url(&AuthorizationRequest {
        client_id: &registered.client_id,
        redirect_uri: loopback.redirect_uri(),
        scope,
        state: &state,
        code_challenge: &pkce.challenge,
    })?;
    launch(&url);

    let code = tokio::time::timeout(LOGIN_TIMEOUT, loopback.wait_for_code(&state))
        .await
        .map_err(|_| anyhow!("no approval received from Beeper Desktop after 5 minutes"))??;
    client
        .exchange_code(
            &meta,
            &registered.client_id,
            loopback.redirect_uri(),
            &code,
            &pkce.verifier,
        )
        .await
        .context("cannot exchange the authorization code for a token")
}

/// Opens `url` in the default browser, without waiting for it.
fn launch_browser(url: &str) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = Command::new("rundll32");
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = Command::new("xdg-open");
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

pub async fn logout(ctx: &Context) -> anyhow::Result<i32> {
    let Some(token) = ctx.store.get(ctx.store_key())? else {
        if ctx.output.is_human() {
            println!(
                "Not logged in: no token stored in the system keychain for {}",
                ctx.client.base_url()
            );
        } else {
            ctx.output.print(&serde_json::json!({
                "revoked": false, "removed": false, "baseUrl": ctx.client.base_url(),
            }))?;
        }
        warn_if_env_overrides(ctx);
        return Ok(0);
    };

    let revoked = match revoke(&ctx.client, &token).await {
        Ok(()) => true,
        Err(e) => {
            eprintln!("warning: could not revoke the token in Beeper Desktop: {e}");
            false
        }
    };
    ctx.store.delete(ctx.store_key())?;

    if !ctx.output.is_human() {
        ctx.output.print(&serde_json::json!({
            "revoked": revoked, "removed": true, "baseUrl": ctx.client.base_url(),
        }))?;
    } else if revoked {
        println!("✓ Logged out: token revoked in Beeper Desktop and removed from the system keychain");
    } else {
        println!("✓ Token removed from the system keychain, but still valid in Beeper Desktop");
        println!("  revoke it there: Settings → Developers → Approved connections");
    }
    warn_if_env_overrides(ctx);
    Ok(if revoked { 0 } else { 1 })
}

async fn revoke(client: &Client, token: &str) -> beepcli_core::Result<()> {
    let meta = client.oauth_metadata().await?;
    client.revoke_token(&meta, token).await
}

pub async fn set(ctx: &Context, from_stdin: bool, no_verify: bool) -> anyhow::Result<i32> {
    let token = read_token(from_stdin)?;

    let scopes = if no_verify {
        None
    } else {
        let info = ctx
            .client
            .with_token(Some(token.clone()))
            .token_info()
            .await
            .map_err(|e| match e {
                Error::Unauthorized { .. } => anyhow!("Beeper Desktop rejected this token; nothing was saved"),
                Error::Unreachable { .. } => anyhow!("{e}\nUse --no-verify to save the token anyway."),
                other => other.into(),
            })?;
        Some(info.scopes().map(str::to_owned).collect::<Vec<_>>())
    };

    ctx.store.set(ctx.store_key(), &token)?;

    if !ctx.output.is_human() {
        ctx.output.print(&serde_json::json!({
            "saved": true,
            "baseUrl": ctx.client.base_url(),
            "verified": scopes.is_some(),
            "scopes": scopes,
        }))?;
    } else {
        println!("✓ Token saved in the system keychain for {}", ctx.client.base_url());
        match &scopes {
            Some(scopes) => println!("  scopes: {}", scopes.join(", ")),
            None => println!("  not verified (--no-verify)"),
        }
    }
    warn_if_env_overrides(ctx);
    Ok(0)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status<'a> {
    base_url: &'a str,
    source: Option<&'static str>,
    valid: bool,
    scopes: Vec<String>,
    client_id: Option<String>,
    error: Option<String>,
}

pub async fn status(ctx: &Context) -> anyhow::Result<i32> {
    let mut status = Status {
        base_url: ctx.client.base_url(),
        source: None,
        valid: false,
        scopes: Vec::new(),
        client_id: None,
        error: None,
    };
    let mut source = None;

    match &ctx.token {
        Err(e) => status.error = Some(e.clone()),
        Ok(None) => status.error = Some("no token configured (run `beepcli auth login`)".into()),
        Ok(Some(token)) => {
            source = Some(token.source);
            status.source = Some(token.source.id());
            match ctx.client.token_info().await {
                Ok(info) => {
                    status.valid = true;
                    status.scopes = info.scopes().map(str::to_owned).collect();
                    status.client_id = info.client_id;
                }
                Err(e) => status.error = Some(e.to_string()),
            }
        }
    }

    if !ctx.output.is_human() {
        ctx.output.print(&status)?;
    } else if status.valid {
        println!(
            "✓ Authenticated to {} with a token from the {}",
            status.base_url,
            source.expect("valid implies a token")
        );
        println!("  scopes: {}", status.scopes.join(", "));
        if let Some(client_id) = &status.client_id {
            println!("  client: {client_id}");
        }
    } else {
        if let Some(source) = source {
            println!("✗ Token from the {source} for {}", status.base_url);
        }
        println!("✗ {}", status.error.as_deref().unwrap_or("unknown error"));
    }
    Ok(if status.valid { 0 } else { 1 })
}

pub fn clear(ctx: &Context) -> anyhow::Result<i32> {
    let removed = ctx.store.delete(ctx.store_key())?;
    if !ctx.output.is_human() {
        ctx.output
            .print(&serde_json::json!({ "removed": removed, "baseUrl": ctx.client.base_url() }))?;
    } else if removed {
        println!("✓ Token removed from the system keychain for {}", ctx.client.base_url());
    } else {
        println!("No token stored in the system keychain for {}", ctx.client.base_url());
    }
    warn_if_env_overrides(ctx);
    Ok(0)
}

fn warn_if_env_overrides(ctx: &Context) {
    if let Ok(Some(token)) = &ctx.token
        && let TokenSource::Env(name) = token.source
    {
        eprintln!("note: {name} is set and takes precedence over the keychain");
    }
}

fn read_token(from_stdin: bool) -> anyhow::Result<String> {
    let raw = if from_stdin || !std::io::stdin().is_terminal() {
        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input)?;
        input
    } else {
        eprintln!("Create a token in Beeper Desktop: Settings → Developers → Approved connections → \"+\".");
        rpassword::prompt_password("Beeper access token (input hidden): ")?
    };
    parse_token(&raw)
}

fn parse_token(raw: &str) -> anyhow::Result<String> {
    let token = raw.trim();
    if token.is_empty() {
        bail!("empty token");
    }
    if token.contains(char::is_whitespace) {
        bail!("the token must be a single line without spaces");
    }
    Ok(token.to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;
    use wiremock::matchers::{body_partial_json, body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::token::tests::MemoryStore;

    async fn oauth_server() -> MockServer {
        let server = MockServer::start().await;
        let base = server.uri();
        // The authorization endpoint is advertised on another address: it must be rebased.
        Mock::given(method("GET"))
            .and(path("/.well-known/oauth-authorization-server"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "authorization_endpoint": "http://localhost:23373/oauth/authorize",
                "token_endpoint": format!("{base}/oauth/token"),
                "registration_endpoint": format!("{base}/oauth/register"),
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/register"))
            .and(body_partial_json(
                json!({"client_name": "beepcli", "scope": "read", "token_endpoint_auth_method": "none"}),
            ))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"client_id": "cid"})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("grant_type=authorization_code"))
            .and(body_string_contains("code=the-code"))
            .and(body_string_contains("client_id=cid"))
            .and(body_string_contains("code_verifier="))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "tok", "token_type": "Bearer", "scope": "read",
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/oauth/userinfo"))
            .and(header("authorization", "Bearer tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "sub": "t1", "scope": "read", "iat": 1, "token_use": "access", "client_id": "cid",
            })))
            .mount(&server)
            .await;
        server
    }

    fn read_only_login() -> LoginArgs {
        LoginArgs {
            scope: vec![Scope::Read, Scope::Read],
            no_browser: true,
            port: 0,
        }
    }

    /// Plays the browser: follows the redirect that Beeper Desktop sends after the approval.
    fn approve(url: &Url, params: &'static str) -> tokio::task::JoinHandle<u16> {
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(q["client_id"], "cid");
        assert_eq!(q["scope"], "read");
        assert_eq!(q["code_challenge_method"], "S256");
        let redirect = format!("{}?{params}&state={}", q["redirect_uri"], q["state"]);
        tokio::spawn(async move { reqwest::get(redirect).await.unwrap().status().as_u16() })
    }

    #[tokio::test]
    async fn login_authorizes_in_the_browser_and_saves_the_token() {
        let server = oauth_server().await;
        let ctx = Context::for_test(&server.uri(), None, Box::new(MemoryStore::default()));
        let mut browser = None;
        let code = login_with(&ctx, &read_only_login(), |url| {
            assert!(url.as_str().starts_with(&format!("{}/oauth/authorize?", server.uri())));
            browser = Some(approve(url, "code=the-code"));
        })
        .await
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(browser.unwrap().await.unwrap(), 200);
        assert_eq!(ctx.store.get(ctx.store_key()).unwrap().as_deref(), Some("tok"));
    }

    #[tokio::test]
    async fn login_fails_when_denied_in_the_app() {
        let server = oauth_server().await;
        let ctx = Context::for_test(&server.uri(), None, Box::new(MemoryStore::default()));
        let mut browser = None;
        let err = login_with(&ctx, &read_only_login(), |url| {
            browser = Some(approve(url, "error=access_denied"))
        })
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("denied in Beeper Desktop"), "{err:#}");
        assert_eq!(browser.unwrap().await.unwrap(), 200);
        assert_eq!(ctx.store.get(ctx.store_key()).unwrap(), None);
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().all(|r| r.url.path() != "/oauth/token"));
    }

    #[tokio::test]
    async fn logout_revokes_then_removes_the_token() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/revoke"))
            .and(body_string_contains("token=tok"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let ctx = Context::for_test(&server.uri(), None, Box::new(MemoryStore::default()));
        ctx.store.set(ctx.store_key(), "tok").unwrap();
        // No metadata published: the default endpoints are used.
        assert_eq!(logout(&ctx).await.unwrap(), 0);
        assert_eq!(ctx.store.get(ctx.store_key()).unwrap(), None);
        assert_eq!(logout(&ctx).await.unwrap(), 0);

        // Revocation failure: removed locally anyway, exit code 1.
        server.reset().await;
        ctx.store.set(ctx.store_key(), "tok").unwrap();
        assert_eq!(logout(&ctx).await.unwrap(), 1);
        assert_eq!(ctx.store.get(ctx.store_key()).unwrap(), None);
    }

    #[test]
    fn parse_token_trims_and_rejects_garbage() {
        assert_eq!(parse_token("  abc123\n").unwrap(), "abc123");
        assert!(parse_token(" \n").is_err());
        assert!(parse_token("abc\ndef").is_err());
    }
}

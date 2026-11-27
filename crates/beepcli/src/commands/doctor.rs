use beepcli_core::Error;
use serde::Serialize;

use crate::context::Context;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub level: Level,
    pub message: String,
}

impl Check {
    fn new(name: impl Into<String>, level: Level, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level,
            message: message.into(),
        }
    }
}

pub async fn run(ctx: &Context) -> anyhow::Result<i32> {
    let checks = run_checks(ctx).await;
    let failed = checks.iter().any(|c| c.level == Level::Fail);

    if !ctx.output.is_human() {
        ctx.output
            .print(&serde_json::json!({ "ok": !failed, "checks": checks }))?;
    } else {
        if let Some(path) = &ctx.config_path {
            println!("  config     {}", path.display());
        }
        for check in &checks {
            let icon = match check.level {
                Level::Ok => "✓",
                Level::Warn => "!",
                Level::Fail => "✗",
            };
            println!("{icon} {:<10} {}", check.name, check.message);
        }
    }
    Ok(if failed { 1 } else { 0 })
}

pub async fn run_checks(ctx: &Context) -> Vec<Check> {
    let mut checks = Vec::new();
    let client = &ctx.client;

    let info = match client.info().await {
        Ok(info) => {
            checks.push(Check::new(
                "api",
                Level::Ok,
                format!("{} {} at {}", info.app.name, info.app.version, client.base_url()),
            ));
            Some(info)
        }
        Err(e) => {
            checks.push(Check::new("api", Level::Fail, e.to_string()));
            None
        }
    };

    let has_token = match &ctx.token {
        Ok(Some(token)) => {
            checks.push(Check::new("token", Level::Ok, format!("found in the {}", token.source)));
            true
        }
        Ok(None) => {
            checks.push(Check::new(
                "token",
                Level::Fail,
                "no token configured (run `beepcli auth login`)",
            ));
            false
        }
        Err(e) => {
            checks.push(Check::new("token", Level::Fail, e.clone()));
            false
        }
    };

    let Some(info) = info else { return checks };
    if !has_token {
        return checks;
    }

    match client.token_info().await {
        Ok(token) => {
            let scopes = token.scopes().collect::<Vec<_>>().join(", ");
            if token.has_scope("write") {
                checks.push(Check::new(
                    "auth",
                    Level::Ok,
                    format!("token accepted (scopes: {scopes})"),
                ));
            } else {
                checks.push(Check::new(
                    "auth",
                    Level::Warn,
                    format!("token accepted but read-only (scopes: {scopes}): sending will fail"),
                ));
            }
        }
        Err(e) => {
            let message = match e {
                Error::Unauthorized { message } => format!("token rejected: {message} (run `beepcli auth login`)"),
                other => other.to_string(),
            };
            checks.push(Check::new("auth", Level::Fail, message));
            return checks;
        }
    }

    match client.accounts().await {
        Ok(accounts) if accounts.is_empty() => {
            checks.push(Check::new(
                "accounts",
                Level::Warn,
                "no chat account connected in Beeper",
            ));
        }
        Ok(accounts) => {
            let connected: Vec<&str> = accounts
                .iter()
                .filter(|a| a.is_connected())
                .map(|a| a.network_name())
                .collect();
            checks.push(Check::new(
                "accounts",
                if connected.is_empty() { Level::Warn } else { Level::Ok },
                format!(
                    "{}/{} connected: {}",
                    connected.len(),
                    accounts.len(),
                    connected.join(", ")
                ),
            ));
            for account in accounts.iter().filter(|a| !a.is_connected()) {
                checks.push(Check::new(
                    "accounts",
                    Level::Warn,
                    format!("{} is {}", account.network_name(), account.status.replace('_', " ")),
                ));
            }
        }
        Err(e) => checks.push(Check::new("accounts", Level::Fail, e.to_string())),
    }

    match &info.endpoints.ws_events {
        Some(url) => checks.push(Check::new("realtime", Level::Ok, format!("WebSocket events at {url}"))),
        None => checks.push(Check::new(
            "realtime",
            Level::Warn,
            "this Beeper version does not advertise the WebSocket events endpoint",
        )),
    }

    checks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::tests::MemoryStore;
    use crate::token::{ResolvedToken, TokenSource};
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn server(scope: &str, accounts: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "app": {"name": "Beeper", "version": "4.3.352"},
                "platform": {"os": "darwin", "arch": "arm64"},
                "server": {"status": "running", "base_url": server.uri()},
                "endpoints": {"ws_events": "http://localhost:23373/v1/ws"}
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/oauth/userinfo"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "sub": "u", "scope": scope, "iat": 1, "token_use": "access"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/accounts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(accounts))
            .mount(&server)
            .await;
        server
    }

    fn account(network: &str, status: &str) -> serde_json::Value {
        json!({
            "accountID": network.to_lowercase(),
            "bridge": {"id": network.to_lowercase(), "type": network.to_lowercase(), "provider": "local"},
            "network": network,
            "user": {"id": "@me"},
            "status": status
        })
    }

    fn ctx(server: &MockServer, token: Option<&str>) -> Context {
        let token = token.map(|t| ResolvedToken {
            token: t.into(),
            source: TokenSource::Keychain,
        });
        Context::for_test(&server.uri(), token, Box::new(MemoryStore::default()))
    }

    fn levels(checks: &[Check]) -> Vec<(&str, Level)> {
        checks.iter().map(|c| (c.name.as_str(), c.level)).collect()
    }

    #[tokio::test]
    async fn healthy_setup_passes_and_flags_disconnected_accounts() {
        let server = server(
            "read write",
            json!([
                account("WhatsApp", "connected"),
                account("Signal", "reconnect_required")
            ]),
        )
        .await;

        let checks = run_checks(&ctx(&server, Some("t"))).await;

        assert_eq!(
            levels(&checks),
            [
                ("api", Level::Ok),
                ("token", Level::Ok),
                ("auth", Level::Ok),
                ("accounts", Level::Ok),
                ("accounts", Level::Warn),
                ("realtime", Level::Ok),
            ]
        );
        assert_eq!(checks[3].message, "1/2 connected: WhatsApp");
        assert_eq!(checks[4].message, "Signal is reconnect required");
    }

    #[tokio::test]
    async fn read_only_token_is_a_warning() {
        let server = server("read", json!([account("Telegram", "connected")])).await;

        let checks = run_checks(&ctx(&server, Some("t"))).await;

        assert_eq!(checks[2].level, Level::Warn);
        assert!(checks.iter().all(|c| c.level != Level::Fail));
    }

    #[tokio::test]
    async fn missing_token_fails_without_calling_authenticated_endpoints() {
        let server = server("read write", json!([])).await;

        let checks = run_checks(&ctx(&server, None)).await;

        assert_eq!(levels(&checks), [("api", Level::Ok), ("token", Level::Fail)]);
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().all(|r| r.url.path() == "/v1/info"));
    }

    #[tokio::test]
    async fn rejected_token_stops_the_checks() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "app": {"name": "Beeper", "version": "4.3.352"},
                "platform": {"os": "darwin", "arch": "arm64"},
                "server": {"status": "running", "base_url": "x"}
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/oauth/userinfo"))
            .respond_with(
                ResponseTemplate::new(401).set_body_json(json!({"message": "Invalid token", "code": "unauthorized"})),
            )
            .mount(&server)
            .await;

        let checks = run_checks(&ctx(&server, Some("bad"))).await;

        assert_eq!(
            levels(&checks),
            [("api", Level::Ok), ("token", Level::Ok), ("auth", Level::Fail)]
        );
        assert!(checks[2].message.contains("Invalid token"));
    }
}

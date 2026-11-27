use std::io::{IsTerminal, Read};

use anyhow::{anyhow, bail};
use beepcli_core::Error;
use serde::Serialize;

use crate::context::Context;
use crate::token::TokenSource;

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
        Ok(None) => status.error = Some("no token configured (run `beepcli auth set`)".into()),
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
    if let Ok(Some(token)) = &ctx.token {
        if let TokenSource::Env(name) = token.source {
            eprintln!("note: {name} is set and takes precedence over the keychain");
        }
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
    use super::*;

    #[test]
    fn parse_token_trims_and_rejects_garbage() {
        assert_eq!(parse_token("  abc123\n").unwrap(), "abc123");
        assert!(parse_token(" \n").is_err());
        assert!(parse_token("abc\ndef").is_err());
    }
}

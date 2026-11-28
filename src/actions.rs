use crate::{
    security::{Vault, public_ip},
    storage::MAX_INPUT,
};
use relay_engine::{Actions, Kind, Method, render};
use reqwest::{Client, Url, redirect::Policy};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct NetworkActions {
    pub db: PgPool,
    pub vault: Vault,
    pub workspace: Uuid,
}

impl Actions for NetworkActions {
    async fn execute(&self, kind: &Kind, input: &Value) -> Result<Value, String> {
        match kind {
            Kind::Http { url, method, body } => {
                let url = render(&Value::String(url.clone()), input)?;
                let url = public_url(url.as_str().ok_or("Invalid URL")?)?;
                let client = pinned_client(&url).await?;
                let mut request = client.request(http_method(*method), url);
                if let Some(body) = body {
                    request = request.json(&render(body, input)?);
                }
                let mut response = request.send().await.map_err(|_| "HTTP request failed")?;
                let status = response.status();
                if !status.is_success() {
                    return Err(format!("HTTP returned status {}", status.as_u16()));
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| "Could not read HTTP response")?
                {
                    if bytes.len() + chunk.len() > MAX_INPUT {
                        return Err("HTTP response exceeds 128 KiB".into());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                    Value::String(String::from_utf8_lossy(&bytes).into_owned())
                });
                Ok(json!({"status":status.as_u16(),"body":body}))
            }
            Kind::Telegram {
                integration_id,
                message,
            } => {
                let secret = self.credentials(integration_id, "telegram").await?;
                let token = secret["bot_token"]
                    .as_str()
                    .ok_or("Telegram token unavailable")?;
                let url = public_url(&format!("https://api.telegram.org/bot{token}/sendMessage"))?;
                let body =
                    json!({"chat_id":secret["chat_id"],"text":message_text(message, input, 4096)?});
                send_message("Telegram", url, &body, None).await
            }
            Kind::Discord {
                integration_id,
                message,
            } => {
                let secret = self.credentials(integration_id, "discord").await?;
                let url = discord_url(
                    secret["webhook_url"]
                        .as_str()
                        .ok_or("Discord endpoint unavailable")?,
                )?;
                let body = json!({"content":message_text(message,input,2000)?,"allowed_mentions":{"parse":[]}});
                send_message("Discord", url, &body, None).await
            }
            Kind::Email {
                integration_id,
                to,
                subject,
                message,
            } => {
                let secret = self.credentials(integration_id, "email").await?;
                let to = message_text(to, input, 254)?;
                if !email_address(&to) {
                    return Err("Invalid recipient address".into());
                }
                let body = json!({"from":secret["from"],"to":[to],"subject":message_text(subject,input,998)?,
                    "text":message_text(message,input,32_768)?});
                send_message(
                    "Resend",
                    public_url("https://api.resend.com/emails")?,
                    &body,
                    secret["api_key"].as_str(),
                )
                .await
            }
            _ => Err("Unknown integration action".into()),
        }
    }
}

impl NetworkActions {
    async fn credentials(&self, id: &str, kind: &str) -> Result<Value, String> {
        let id = Uuid::parse_str(id).map_err(|_| "Invalid integration identifier")?;
        let (encrypted,): (Vec<u8>,) = sqlx::query_as(
            "SELECT secret FROM integrations WHERE workspace_id=$1 AND id=$2 AND kind=$3",
        )
        .bind(self.workspace)
        .bind(id)
        .bind(kind)
        .fetch_one(&self.db)
        .await
        .map_err(|_| "Integration unavailable")?;
        let clear = self
            .vault
            .open("integration", self.workspace, id, &encrypted)
            .map_err(|_| "Integration unavailable")?;
        serde_json::from_slice(&clear).map_err(|_| "Integration unavailable".into())
    }
}

pub fn validate_credentials(kind: &str, value: Value) -> Result<Value, &'static str> {
    let field = |name| {
        value
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    match kind {
        "telegram" => {
            let token = field("bot_token");
            let Some((id, key)) = token.split_once(':') else {
                return Err("Invalid Telegram bot token");
            };
            if id.is_empty()
                || !id.bytes().all(|b| b.is_ascii_digit())
                || !(20..=128).contains(&key.len())
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Err("Invalid Telegram bot token");
            }
            let chat = field("chat_id");
            let valid_chat = chat.parse::<i64>().is_ok()
                || chat.strip_prefix('@').is_some_and(|name| {
                    (1..=64).contains(&name.len())
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                });
            if !valid_chat {
                return Err("Enter a Telegram chat ID or @channel");
            }
            let chat = chat
                .parse::<i64>()
                .map_or_else(|_| json!(chat), |id| json!(id));
            Ok(json!({"bot_token":token,"chat_id":chat}))
        }
        "discord" => Ok(json!({"webhook_url":discord_url(field("webhook_url"))
            .map_err(|_| "Invalid Discord webhook URL")?.as_str()})),
        "email" => {
            let key = field("api_key");
            let from = field("from");
            if !key.starts_with("re_")
                || !(12..=256).contains(&key.len())
                || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || !email_address(from)
            {
                return Err("Enter a Resend API key and verified sender address");
            }
            Ok(json!({"api_key":key,"from":from}))
        }
        _ => Err("Unknown integration kind"),
    }
}

fn email_address(address: &str) -> bool {
    address.len() <= 254
        && address.is_ascii()
        && !address
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        && address.split_once('@').is_some_and(|(user, domain)| {
            !user.is_empty() && !domain.contains('@') && domain.contains('.')
        })
}

fn discord_url(value: &str) -> Result<Url, String> {
    let url = public_url(value)?;
    let segments: Vec<_> = url.path_segments().into_iter().flatten().collect();
    if url.scheme() != "https"
        || url.host_str() != Some("discord.com")
        || url.query().is_some()
        || segments.len() != 4
        || segments[0..2] != ["api", "webhooks"]
        || segments[2].is_empty()
        || !segments[2].bytes().all(|b| b.is_ascii_digit())
        || !(16..=180).contains(&segments[3].len())
        || !segments[3]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid Discord webhook URL".into());
    }
    Ok(url)
}

fn message_text(template: &Value, input: &Value, max: usize) -> Result<String, String> {
    let message = match render(template, input)? {
        Value::String(text) => text,
        value => value.to_string(),
    };
    if message.trim().is_empty() || message.chars().count() > max {
        return Err(format!("Message field must contain 1–{max} characters"));
    }
    Ok(message)
}

async fn send_message(
    service: &str,
    url: Url,
    body: &Value,
    token: Option<&str>,
) -> Result<Value, String> {
    let client = pinned_client(&url).await?;
    let mut request = client.post(url).json(body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|_| format!("{service} request failed"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{service} returned status {}", status.as_u16()));
    }
    Ok(json!({"delivered":true,"status":status.as_u16()}))
}

fn http_method(method: Method) -> reqwest::Method {
    match method {
        Method::Get => reqwest::Method::GET,
        Method::Post => reqwest::Method::POST,
        Method::Put => reqwest::Method::PUT,
        Method::Patch => reqwest::Method::PATCH,
        Method::Delete => reqwest::Method::DELETE,
        Method::Head => reqwest::Method::HEAD,
        Method::Options => reqwest::Method::OPTIONS,
    }
}

fn public_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "Invalid HTTP URL")?;
    if value.len() > 4096
        || !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port_or_known_default() != Some(if url.scheme() == "https" { 443 } else { 80 })
    {
        return Err(
            "Use an HTTP(S) URL with its default port and without credentials or fragment".into(),
        );
    }
    if let Some(host) = url.host_str()
        && let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>()
        && !public_ip(ip)
    {
        return Err("Destination address is not public".into());
    }
    Ok(url)
}

async fn pinned_client(url: &Url) -> Result<Client, String> {
    let host = url.host_str().ok_or("HTTP URL is missing a host")?;
    let port = url
        .port_or_known_default()
        .ok_or("HTTP URL is missing a port")?;
    let host = host.trim_matches(['[', ']']);
    let mut client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10));
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !public_ip(ip) {
            return Err("Destination address is not public".into());
        }
    } else {
        let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| "Destination hostname could not be resolved")?
            .collect();
        if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
            return Err("Destination address is not public".into());
        }
        // При подключении используем только адреса, которые прошли проверку.
        client = client.resolve_to_addrs(host, &addresses);
    }
    client
        .build()
        .map_err(|_| "Could not initialize HTTP client".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_urls_and_discord_provider() {
        for url in [
            "http://127.1",
            "https://[::1]/",
            "http://user@any.org",
            "https://example.org:8443",
            "file:///etc/passwd",
        ] {
            assert!(public_url(url).is_err(), "{url}");
        }
        assert!(public_url("https://example.org/path?q=relay").is_ok());
        assert!(discord_url("https://example.org/api/webhooks/123/abcdefghijklmnop").is_err());
        assert!(discord_url("https://discord.com/api/webhooks/123/abcdefghijklmnop").is_ok());
    }

    #[tokio::test]
    async fn rejects_nonpublic_addresses_after_name_resolution() {
        let url = public_url("http://localhost/").unwrap();
        assert!(pinned_client(&url).await.is_err());
    }
}

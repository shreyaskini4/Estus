use std::time::Duration;

use anyhow::Result;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ATTEMPTS: usize = 2;
const DISCORD_EMBED_COLOR_CYAN: u32 = 0x22D3EE;

/// Notification category used for webhook gating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookCategory {
    Spike,
    Health,
    DailySummary,
    Test,
}

/// Snapshot of webhook delivery configuration derived from application settings.
///
/// Messages sent through webhooks must contain **only** drive nickname (or generic
/// `"Drive"` / model), numeric metrics, and culprit process name — never serial numbers,
/// personal file paths, or usernames.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebhookConfig {
    pub discord_url: Option<String>,
    pub telegram_token: Option<String>,
    pub telegram_chat_id: Option<String>,
    pub spikes: bool,
    pub health: bool,
    pub daily_summary: bool,
}

fn non_empty_trimmed(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

impl From<&crate::app_core::Settings> for WebhookConfig {
    fn from(settings: &crate::app_core::Settings) -> Self {
        Self {
            discord_url: non_empty_trimmed(&settings.webhook_discord_url),
            telegram_token: non_empty_trimmed(&settings.webhook_telegram_token),
            telegram_chat_id: non_empty_trimmed(&settings.webhook_telegram_chat_id),
            spikes: settings.webhook_spikes,
            health: settings.webhook_health,
            daily_summary: settings.webhook_daily_summary,
        }
    }
}

impl WebhookConfig {
    /// Returns whether notifications for `category` are enabled.
    /// `WebhookCategory::Test` is always allowed when a destination is configured.
    pub fn is_category_enabled(&self, category: WebhookCategory) -> bool {
        match category {
            WebhookCategory::Spike => self.spikes,
            WebhookCategory::Health => self.health,
            WebhookCategory::DailySummary => self.daily_summary,
            WebhookCategory::Test => true,
        }
    }

    fn effective_discord_url(&self) -> Option<&str> {
        self.discord_url.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    fn effective_telegram(&self) -> Option<(&str, &str)> {
        let token = self
            .telegram_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let chat_id = self
            .telegram_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some((token, chat_id))
    }

    /// Returns `true` if at least one Discord or Telegram destination is configured.
    pub fn has_any_destination(&self) -> bool {
        self.effective_discord_url().is_some() || self.effective_telegram().is_some()
    }
}

/// Masks a secret string for safe UI display, exposing at most the last 4 characters.
///
/// Examples:
/// - `""` -> `""`
/// - `"abc"` -> `"••••••••"`
/// - `"1234567890a1b2"` -> `"••••••••a1b2"`
pub fn mask_secret(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let char_count = trimmed.chars().count();
    if char_count <= 4 {
        return "••••••••".to_string();
    }
    let tail: String = trimmed.chars().skip(char_count - 4).collect();
    format!("••••••••{tail}")
}

/// Strips any occurrences of `secrets` from an error message before logging or returning.
pub fn sanitize_error_url(err: &str, secrets: &[&str]) -> String {
    let mut sanitized = err.to_string();
    for secret in secrets {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            sanitized = sanitized.replace(trimmed, "[REDACTED]");
        }
        if !secret.is_empty() && *secret != trimmed {
            sanitized = sanitized.replace(secret, "[REDACTED]");
        }
    }
    sanitized
}

/// Builds a Discord webhook JSON payload with an embed.
pub fn format_discord_payload(title: &str, body: &str) -> serde_json::Value {
    serde_json::json!({
        "embeds": [
            {
                "title": title,
                "description": body,
                "color": DISCORD_EMBED_COLOR_CYAN,
            }
        ]
    })
}

/// Builds a Telegram Bot API `sendMessage` JSON payload.
pub fn format_telegram_payload(chat_id: &str, title: &str, body: &str) -> serde_json::Value {
    let text = if title.is_empty() {
        body.to_string()
    } else if body.is_empty() {
        title.to_string()
    } else {
        format!("{title}\n\n{body}")
    };
    serde_json::json!({
        "chat_id": chat_id,
        "text": text,
    })
}

fn build_agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .build();
    config.into()
}

fn post_json_with_retry(
    agent: &ureq::Agent,
    url: &str,
    payload: &serde_json::Value,
    secrets: &[&str],
) -> Result<()> {
    let mut last_err = String::new();
    for _attempt in 0..MAX_ATTEMPTS {
        match agent.post(url).send_json(payload) {
            Ok(_resp) => return Ok(()),
            Err(e) => {
                last_err = sanitize_error_url(&e.to_string(), secrets);
            }
        }
    }
    Err(anyhow::anyhow!("{last_err}"))
}

/// Synchronously delivers a webhook notification to all configured endpoints when `category` is enabled.
///
/// Uses a 5-second timeout and retries once on failure. Returned errors are sanitized so that
/// webhook URLs and Telegram bot tokens are never leaked.
pub fn send_sync(
    cfg: &WebhookConfig,
    category: WebhookCategory,
    title: &str,
    body: &str,
) -> Result<()> {
    if !cfg.is_category_enabled(category) {
        return Ok(());
    }

    let discord_url = cfg.effective_discord_url();
    let telegram = cfg.effective_telegram();

    if discord_url.is_none() && telegram.is_none() {
        if category == WebhookCategory::Test {
            return Err(anyhow::anyhow!("No webhook destination configured"));
        }
        return Ok(());
    }

    let agent = build_agent();
    let mut errors: Vec<String> = Vec::new();

    if let Some(url) = discord_url {
        let payload = format_discord_payload(title, body);
        if let Err(e) = post_json_with_retry(&agent, url, &payload, &[url]) {
            errors.push(format!("Discord: {e}"));
        }
    }

    if let Some((token, chat_id)) = telegram {
        let url = format!("https://api.telegram.org/bot{token}/sendMessage");
        let payload = format_telegram_payload(chat_id, title, body);
        if let Err(e) = post_json_with_retry(&agent, &url, &payload, &[&url, token]) {
            errors.push(format!("Telegram: {e}"));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!("{}", errors.join("; ")))
    }
}

/// Asynchronously delivers a webhook notification on a background thread.
///
/// Failures never block or panic the caller; only sanitized error details are logged to `estus.log`.
pub fn send_async(cfg: WebhookConfig, category: WebhookCategory, title: String, body: String) {
    if !cfg.is_category_enabled(category) || !cfg.has_any_destination() {
        return;
    }

    std::thread::spawn(move || {
        if let Err(e) = send_sync(&cfg, category, &title, &body) {
            crate::logger::log_warn(&format!("Webhook delivery failed ({category:?}): {e}"));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mask_secret() {
        assert_eq!(mask_secret(""), "");
        assert_eq!(mask_secret("   "), "");
        assert_eq!(mask_secret("a"), "••••••••");
        assert_eq!(mask_secret("abcd"), "••••••••");
        assert_eq!(mask_secret("1234567890a1b2"), "••••••••a1b2");
        assert_eq!(mask_secret("  tok_xyz_9999  "), "••••••••9999");
        assert_eq!(mask_secret("🔒🔑🦀✨é"), "••••••••🔑🦀✨é");
    }

    #[test]
    fn test_sanitize_error_url() {
        let discord = "https://discord.com/api/webhooks/12345/secret_token_abc";
        let tg_token = "987654:AAH_super_secret_token";
        let tg_url = format!("https://api.telegram.org/bot{tg_token}/sendMessage");

        let raw_err = format!("transport error calling {discord} and {tg_url}");
        let sanitized = sanitize_error_url(&raw_err, &[discord, &tg_url, tg_token]);
        assert!(!sanitized.contains("secret_token_abc"));
        assert!(!sanitized.contains(tg_token));
        assert!(sanitized.contains("[REDACTED]"));

        // Empty secret entries should not corrupt the string
        let unchanged = sanitize_error_url("timeout after 5s", &["", "   "]);
        assert_eq!(unchanged, "timeout after 5s");
    }

    #[test]
    fn test_format_discord_payload() {
        let payload = format_discord_payload("SSD Spike Alert", "System SSD wrote 12.4 GB (browser.exe)");
        let embed = &payload["embeds"][0];
        assert_eq!(embed["title"], "SSD Spike Alert");
        assert_eq!(embed["description"], "System SSD wrote 12.4 GB (browser.exe)");
        assert_eq!(embed["color"], DISCORD_EMBED_COLOR_CYAN);
    }

    #[test]
    fn test_format_telegram_payload() {
        let payload = format_telegram_payload("123456", "Daily Summary", "Total: 18.2 GB");
        assert_eq!(payload["chat_id"], "123456");
        assert_eq!(payload["text"], "Daily Summary\n\nTotal: 18.2 GB");

        let body_only = format_telegram_payload("123456", "", "Only body");
        assert_eq!(body_only["text"], "Only body");
    }

    #[test]
    fn test_category_gating_and_from_settings() {
        let settings = crate::app_core::Settings {
            webhook_discord_url: Some("  https://example.invalid/hook  ".to_string()),
            webhook_telegram_token: Some("   ".to_string()),
            webhook_telegram_chat_id: Some("42".to_string()),
            webhook_spikes: true,
            webhook_health: false,
            webhook_daily_summary: false,
            ..Default::default()
        };

        let cfg = WebhookConfig::from(&settings);
        assert_eq!(cfg.discord_url.as_deref(), Some("https://example.invalid/hook"));
        assert_eq!(cfg.telegram_token, None);
        assert_eq!(cfg.telegram_chat_id.as_deref(), Some("42"));
        assert!(cfg.has_any_destination());

        assert!(cfg.is_category_enabled(WebhookCategory::Spike));
        assert!(!cfg.is_category_enabled(WebhookCategory::Health));
        assert!(!cfg.is_category_enabled(WebhookCategory::DailySummary));
        assert!(cfg.is_category_enabled(WebhookCategory::Test));

        // Disabled category is a no-op and succeeds without touching the network
        assert!(send_sync(&cfg, WebhookCategory::Health, "Title", "Body").is_ok());
        assert!(send_sync(&cfg, WebhookCategory::DailySummary, "Title", "Body").is_ok());

        // Test with no destination configured returns an error
        let empty = WebhookConfig::default();
        assert!(!empty.has_any_destination());
        assert!(send_sync(&empty, WebhookCategory::Test, "Test", "Body").is_err());
    }
}

//! Plan, usage limits and spend of a provider's account, for the sidebar's
//! usage popovers. Each provider reads them from its own source; the parsers
//! here are pure so they can be tested against recorded responses.

use chrono::{DateTime, TimeZone as _, Utc};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    /// The subscription, e.g. "Max 5x" or "Pro+".
    pub plan: Option<String>,
    /// List price of the plan, in US dollars a month.
    pub monthly_price: Option<f64>,
    pub meters: Vec<UsageMeter>,
    /// Pay-as-you-go spend on top of the plan.
    pub spend: Option<Spend>,
    /// This month's use priced at public API rates.
    pub api_value: Option<ApiValue>,
    /// Shown when the provider reports nothing else worth knowing.
    pub note: Option<String>,
    pub fetched_at: DateTime<Utc>,
}

impl Usage {
    pub fn new(plan: Option<String>, monthly_price: Option<f64>) -> Self {
        Self {
            plan,
            monthly_price,
            meters: Vec::new(),
            spend: None,
            api_value: None,
            note: None,
            fetched_at: Utc::now(),
        }
    }
}

/// One usage limit, drawn as a bar.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageMeter {
    pub label: String,
    /// 0–100.
    pub used_percent: f32,
    /// e.g. "212 / 300".
    pub detail: Option<String>,
    pub resets_at: Option<DateTime<Utc>>,
}

/// What usage would have cost at public API prices.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiValue {
    pub amount_usd: f64,
    pub tokens: u64,
    /// Models used that have no public price; their tokens aren't in the amount.
    pub unpriced: Vec<String>,
    /// What was counted, e.g. "Claude Code on this computer".
    pub source: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spend {
    pub label: String,
    pub amount: f64,
    pub limit: Option<f64>,
    /// ISO 4217 code, e.g. "USD".
    pub currency: String,
}

impl Spend {
    /// `$3.40 of $50.00`.
    pub fn summary(&self) -> String {
        let amount = money(self.amount, &self.currency);
        match self.limit {
            Some(limit) => format!("{amount} of {}", money(limit, &self.currency)),
            None => amount,
        }
    }
}

/// `$20.00`, `€4.50`, or `12.00 CHF`.
pub fn money(amount: f64, currency: &str) -> String {
    match currency {
        "USD" => format!("${amount:.2}"),
        "EUR" => format!("€{amount:.2}"),
        "GBP" => format!("£{amount:.2}"),
        other => format!("{amount:.2} {other}"),
    }
}

fn title_case(s: &str) -> String {
    s.split(['_', '-', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map_or_else(String::new, |c| {
                c.to_uppercase().chain(chars).collect::<String>()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// MARK: Claude

/// The Claude plan from Claude Code's credentials: `subscriptionType` and
/// `rateLimitTier` (e.g. `default_claude_max_5x`).
pub fn claude_plan(
    subscription: Option<&str>,
    tier: Option<&str>,
) -> (Option<String>, Option<f64>) {
    let tier = tier.unwrap_or_default();
    // List prices as of October 2026.
    match subscription.unwrap_or_default() {
        "max" if tier.contains("20x") => (Some("Max 20x".into()), Some(200.)),
        "max" => (Some("Max 5x".into()), Some(100.)),
        "pro" => (Some("Pro".into()), Some(20.)),
        "team" => (Some("Team".into()), Some(25.)),
        "enterprise" => (Some("Enterprise".into()), None),
        "" => (None, None),
        other => (Some(title_case(other)), None),
    }
}

fn claude_limit_label(kind: &str) -> String {
    match kind {
        "session" => "Session (5 h)".into(),
        "weekly_all" => "Week".into(),
        "weekly_opus" => "Week · Opus".into(),
        "weekly_sonnet" => "Week · Sonnet".into(),
        other => title_case(other),
    }
}

fn iso_time(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&Utc))
}

/// Anthropic's `GET /api/oauth/usage`, the numbers behind Claude Code's
/// `/usage`.
pub fn parse_claude_usage(v: &Value, usage: &mut Usage) {
    if let Some(limits) = v["limits"].as_array() {
        for l in limits {
            usage.meters.push(UsageMeter {
                label: claude_limit_label(l["kind"].as_str().unwrap_or_default()),
                used_percent: l["percent"].as_f64().unwrap_or_default() as f32,
                detail: None,
                resets_at: iso_time(&l["resets_at"]),
            });
        }
    } else {
        for (key, label) in [
            ("five_hour", "Session (5 h)"),
            ("seven_day", "Week"),
            ("seven_day_opus", "Week · Opus"),
            ("seven_day_sonnet", "Week · Sonnet"),
        ] {
            let w = &v[key];
            if let Some(percent) = w["utilization"].as_f64() {
                usage.meters.push(UsageMeter {
                    label: label.into(),
                    used_percent: percent as f32,
                    detail: None,
                    resets_at: iso_time(&w["resets_at"]),
                });
            }
        }
    }
    let extra = &v["extra_usage"];
    if extra["is_enabled"].as_bool() == Some(true) || extra["used_credits"].as_f64() > Some(0.) {
        let scale = 10f64.powi(extra["decimal_places"].as_i64().unwrap_or(2) as i32);
        usage.spend = Some(Spend {
            label: "Extra usage".into(),
            amount: extra["used_credits"].as_f64().unwrap_or_default() / scale,
            limit: extra["monthly_limit"].as_f64().map(|l| l / scale),
            currency: extra["currency"].as_str().unwrap_or("USD").into(),
        });
    }
}

// MARK: ChatGPT

/// The ChatGPT plan from Codex's `planType`.
pub fn chatgpt_plan(plan: &str) -> (Option<String>, Option<f64>) {
    // List prices as of October 2026.
    match plan {
        "free" => (Some("Free".into()), Some(0.)),
        "go" => (Some("Go".into()), Some(8.)),
        "plus" => (Some("Plus".into()), Some(20.)),
        "prolite" => (Some("Pro (5x)".into()), Some(100.)),
        "pro" => (Some("Pro".into()), Some(200.)),
        "team" | "business" => (Some("Business".into()), Some(25.)),
        "enterprise" => (Some("Enterprise".into()), None),
        "edu" => (Some("Edu".into()), None),
        "" | "unknown" => (None, None),
        other => (Some(title_case(other)), None),
    }
}

fn window_label(minutes: i64) -> String {
    match minutes {
        10080 => "Week".into(),
        1440 => "Day".into(),
        m if m % 1440 == 0 => format!("{} days", m / 1440),
        m if m % 60 == 0 => format!("Session ({} h)", m / 60),
        m => format!("{m} min"),
    }
}

/// Codex app-server's `account/rateLimits/read`.
pub fn parse_codex_rate_limits(v: &Value, usage: &mut Usage) {
    let limits = &v["rateLimits"];
    if usage.plan.is_none()
        && let Some(plan) = limits["planType"].as_str()
    {
        (usage.plan, usage.monthly_price) = chatgpt_plan(plan);
    }
    for window in [&limits["primary"], &limits["secondary"]] {
        let Some(percent) = window["usedPercent"].as_f64() else {
            continue;
        };
        usage.meters.push(UsageMeter {
            label: window_label(window["windowDurationMins"].as_i64().unwrap_or_default()),
            used_percent: percent as f32,
            detail: None,
            resets_at: window["resetsAt"]
                .as_i64()
                .and_then(|s| Utc.timestamp_opt(s, 0).single()),
        });
    }
    let credits = &limits["credits"];
    if credits["hasCredits"].as_bool() == Some(true) {
        let balance = credits["balance"]
            .as_str()
            .and_then(|b| b.parse::<f64>().ok())
            .or_else(|| credits["balance"].as_f64());
        usage.note = Some(match balance {
            _ if credits["unlimited"].as_bool() == Some(true) => "Unlimited credits".into(),
            Some(balance) => format!("{balance} credits left"),
            None => "Has credits".into(),
        });
    }
}

// MARK: Copilot

/// The Copilot plan from `copilot_plan` / the token's SKU.
pub fn copilot_plan(plan: &str) -> (Option<String>, Option<f64>) {
    // List prices as of October 2026.
    match plan {
        "free" | "free_limited_copilot" => (Some("Free".into()), Some(0.)),
        "individual" | "pro" | "copilot_for_individuals" => (Some("Pro".into()), Some(10.)),
        "individual_pro" | "pro_plus" | "pro+" => (Some("Pro+".into()), Some(39.)),
        "max" => (Some("Max".into()), Some(100.)),
        "business" => (Some("Business".into()), Some(19.)),
        "enterprise" => (Some("Enterprise".into()), Some(39.)),
        "" => (None, None),
        other => (Some(title_case(other)), None),
    }
}

/// GitHub's `GET /copilot_internal/user`.
pub fn parse_copilot_quota(v: &Value, usage: &mut Usage) {
    if let Some(plan) = v["copilot_plan"].as_str() {
        (usage.plan, usage.monthly_price) = copilot_plan(plan);
    }
    let resets_at = v["quota_reset_date_utc"]
        .as_str()
        .or(v["quota_reset_date"].as_str())
        .and_then(|d| {
            DateTime::parse_from_rfc3339(d)
                .map(|t| t.with_timezone(&Utc))
                .ok()
                .or_else(|| {
                    chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
                        .ok()
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                        .map(|t| t.and_utc())
                })
        });
    let mut unlimited = Vec::new();
    for (key, label) in [
        ("premium_interactions", "Premium requests"),
        ("chat", "Chat"),
        ("completions", "Completions"),
    ] {
        let q = &v["quota_snapshots"][key];
        if q.is_null() {
            continue;
        }
        if q["unlimited"].as_bool() == Some(true) {
            unlimited.push(label);
            continue;
        }
        let entitlement = q["entitlement"].as_f64();
        let remaining = q["remaining"].as_f64().or(q["quota_remaining"].as_f64());
        let used_percent = match (q["percent_remaining"].as_f64(), entitlement, remaining) {
            (Some(left), _, _) => 100. - left,
            (None, Some(total), Some(left)) if total > 0. => (total - left) / total * 100.,
            _ => continue,
        };
        let detail = match (entitlement, remaining) {
            (Some(total), Some(left)) => {
                let mut d = format!("{} / {}", (total - left).max(0.).round(), total.round());
                if let Some(over) = q["overage_count"].as_f64().filter(|o| *o > 0.) {
                    d.push_str(&format!(" · {} over", over.round()));
                }
                Some(d)
            }
            _ => None,
        };
        usage.meters.push(UsageMeter {
            label: label.into(),
            used_percent: used_percent.clamp(0., 100.) as f32,
            detail,
            resets_at,
        });
    }
    if !unlimited.is_empty() {
        usage.note = Some(format!("Unlimited: {}", unlimited.join(", ")));
    }
}

// MARK: OpenRouter

/// OpenRouter's `GET /api/v1/key`.
pub fn parse_openrouter_key(v: &Value, usage: &mut Usage) {
    let d = &v["data"];
    let limit = d["limit"].as_f64();
    if let Some(month) = d["usage_monthly"].as_f64().or(d["usage"].as_f64()) {
        usage.spend = Some(Spend {
            label: "This month".into(),
            amount: month,
            limit: None,
            currency: "USD".into(),
        });
    }
    if let (Some(limit), Some(remaining)) = (limit, d["limit_remaining"].as_f64())
        && limit > 0.
    {
        usage.meters.push(UsageMeter {
            label: "Key limit".into(),
            used_percent: ((limit - remaining) / limit * 100.).clamp(0., 100.) as f32,
            detail: Some(format!(
                "{} of {}",
                money(limit - remaining, "USD"),
                money(limit, "USD")
            )),
            resets_at: None,
        });
    }
    if d["is_free_tier"].as_bool() == Some(true) {
        usage.plan = Some("Free tier".into());
    } else {
        usage.plan = Some("Pay as you go".into());
    }
}

// MARK: Grok

/// The Grok CLI backend's `GET /v1/billing?format=credits`. Amounts are in
/// cents, as `{"val": n}`; every field may be missing.
pub fn parse_grok_billing(v: &Value, usage: &mut Usage) {
    let config = &v["config"];
    let cents = |key: &str| config[key]["val"].as_f64().unwrap_or_default().abs() / 100.;
    usage.plan = ["subscriptionTier", "subscription_tier"]
        .into_iter()
        .find_map(|key| v[key].as_str())
        .filter(|plan| !plan.is_empty())
        .map(str::to_string);
    let period = &config["currentPeriod"];
    let percent = config["creditUsagePercent"].as_f64().or_else(|| {
        let limit = cents("monthlyLimit");
        (limit > 0.).then(|| cents("used") / limit * 100.)
    });
    match percent {
        Some(percent) => usage.meters.push(UsageMeter {
            label: match period["type"].as_str() {
                Some(kind) if kind.ends_with("WEEKLY") => "Week".into(),
                _ => "Month".into(),
            },
            used_percent: percent.clamp(0., 100.) as f32,
            detail: None,
            resets_at: iso_time(&period["end"]).or_else(|| iso_time(&config["billingPeriodEnd"])),
        }),
        None => usage.note = Some("xAI doesn't say how much of the plan is used".into()),
    }
    let cap = cents("onDemandCap");
    if cap > 0. {
        usage.spend = Some(Spend {
            label: "Extra usage".into(),
            amount: cents("onDemandUsed"),
            limit: Some(cap),
            currency: "USD".into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn empty() -> Usage {
        Usage::new(None, None)
    }

    #[test]
    fn parses_claude_usage() {
        // Trimmed from a live response.
        let v = json!({
            "five_hour": {"utilization": 49.0, "resets_at": "2026-10-07T23:09:59.867786+00:00"},
            "seven_day": {"utilization": 8.0, "resets_at": "2026-10-10T01:59:59.867809+00:00"},
            "extra_usage": {"is_enabled": true, "monthly_limit": 2000, "used_credits": 340.0,
                            "currency": "EUR", "decimal_places": 2},
            "limits": [
                {"kind": "session", "percent": 49, "resets_at": "2026-10-07T23:09:59.867786+00:00"},
                {"kind": "weekly_all", "percent": 8, "resets_at": "2026-10-10T01:59:59.867809+00:00"}
            ]
        });
        let mut usage = empty();
        parse_claude_usage(&v, &mut usage);
        let labels: Vec<_> = usage
            .meters
            .iter()
            .map(|m| (m.label.as_str(), m.used_percent))
            .collect();
        assert_eq!(labels, [("Session (5 h)", 49.), ("Week", 8.)]);
        assert!(usage.meters[0].resets_at.is_some());
        assert_eq!(usage.spend.unwrap().summary(), "€3.40 of €20.00");
        assert_eq!(
            claude_plan(Some("max"), Some("default_claude_max_20x"))
                .0
                .as_deref(),
            Some("Max 20x")
        );
        assert_eq!(
            claude_plan(Some("pro"), Some("default_claude_ai")),
            (Some("Pro".into()), Some(20.))
        );
    }

    #[test]
    fn parses_codex_rate_limits() {
        // From a live `account/rateLimits/read`.
        let v = json!({"rateLimits": {
            "primary": {"usedPercent": 12, "windowDurationMins": 300, "resetsAt": 1792005606},
            "secondary": {"usedPercent": 3, "windowDurationMins": 10080, "resetsAt": 1792505606},
            "credits": {"hasCredits": false, "unlimited": false, "balance": "0"},
            "planType": "prolite"
        }});
        let mut usage = empty();
        parse_codex_rate_limits(&v, &mut usage);
        assert_eq!(usage.plan.as_deref(), Some("Pro (5x)"));
        let labels: Vec<_> = usage.meters.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["Session (5 h)", "Week"]);
        assert_eq!(usage.meters[0].resets_at.unwrap().timestamp(), 1792005606);
        assert_eq!(usage.note, None);
    }

    #[test]
    fn parses_copilot_quota() {
        let v = json!({
            "copilot_plan": "individual",
            "quota_reset_date": "2026-11-01",
            "quota_snapshots": {
                "premium_interactions": {"entitlement": 300, "remaining": 88,
                                         "percent_remaining": 29.3, "unlimited": false,
                                         "overage_count": 0},
                "chat": {"unlimited": true},
                "completions": {"unlimited": true}
            }
        });
        let mut usage = empty();
        parse_copilot_quota(&v, &mut usage);
        assert_eq!(usage.plan.as_deref(), Some("Pro"));
        assert_eq!(usage.monthly_price, Some(10.));
        let m = &usage.meters[0];
        assert_eq!(m.label, "Premium requests");
        assert_eq!(m.detail.as_deref(), Some("212 / 300"));
        assert!((m.used_percent - 70.7).abs() < 0.1);
        assert!(m.resets_at.is_some());
        assert_eq!(usage.note.as_deref(), Some("Unlimited: Chat, Completions"));
    }

    #[test]
    fn parses_grok_billing() {
        let mut u = empty();
        let v = json!({"subscriptionTier": "SuperGrok", "config": {
            "creditUsagePercent": 34.0,
            "currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY",
                "start": "2026-12-28T00:00:00Z", "end": "2027-01-04T00:00:00Z"},
            "onDemandCap": {"val": 5000}, "onDemandUsed": {"val": 340},
        }});
        parse_grok_billing(&v, &mut u);
        assert_eq!(u.plan.as_deref(), Some("SuperGrok"));
        assert_eq!(u.meters.len(), 1);
        assert_eq!(
            (u.meters[0].label.as_str(), u.meters[0].used_percent),
            ("Week", 34.)
        );
        assert!(u.meters[0].resets_at.is_some());
        assert_eq!(u.spend.unwrap().summary(), "$3.40 of $50.00");

        // A month in money; a cap of nothing (`{}` is zero) isn't a limit.
        let mut u = empty();
        let v = json!({"config": {"monthlyLimit": {"val": 2000}, "used": {"val": 500},
            "billingPeriodEnd": "2027-02-01T00:00:00Z", "onDemandCap": {}}});
        parse_grok_billing(&v, &mut u);
        assert_eq!(
            (u.meters[0].label.as_str(), u.meters[0].used_percent),
            ("Month", 25.)
        );
        assert!(u.meters[0].resets_at.is_some() && u.spend.is_none());

        // Not told is not 0%.
        let mut u = empty();
        parse_grok_billing(&json!({"config": {}}), &mut u);
        assert!(u.meters.is_empty() && u.note.is_some());
    }

    #[test]
    fn parses_openrouter_key() {
        let v = json!({"data": {"usage": 41.5, "usage_monthly": 12.25, "limit": 50.0,
                                "limit_remaining": 8.5, "is_free_tier": false}});
        let mut usage = empty();
        parse_openrouter_key(&v, &mut usage);
        assert_eq!(usage.spend.unwrap().summary(), "$12.25");
        assert_eq!(usage.meters[0].detail.as_deref(), Some("$41.50 of $50.00"));
        assert_eq!(usage.plan.as_deref(), Some("Pay as you go"));
    }
}

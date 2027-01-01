/// xAI's OAuth endpoints hang off this.
pub const ISSUER: &str = "https://auth.x.ai/oauth2";
/// The Grok CLI's public client id (no secret); xAI refuses ids it hasn't
/// registered and has no registration for others.
pub const CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
pub const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
/// Who uses the client id, so xAI can tell Girard's sign-ins apart.
pub const REFERRER: &str = "girard";

/// Where models are served. The subscription covers it for plans with API
/// access.
pub const API_BASE: &str = "https://api.x.ai/v1";

/// How much of the plan is used, from the Grok CLI's own backend: xAI has no
/// public API for it.
pub const BILLING_URL: &str = "https://cli-chat-proxy.grok.com/v1/billing?format=credits";
/// The marker [`BILLING_URL`] wants with a subscription's token.
pub const BILLING_MARKER: (&str, &str) = ("x-xai-token-auth", "xai-grok-cli");

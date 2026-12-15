//! Signing in to the user's Entra app: the authorization code flow with
//! PKCE on a `http://localhost` redirect, as [`mcp_client::oauth`] does for
//! MCP servers, at the tenant's v2.0 endpoints. Also turns Entra's AADSTS
//! errors into what to do about them.

use std::collections::BTreeSet;

use anyhow::Result;
use base64::Engine as _;
use serde_json::Value;

use super::{GraphConfig, SIGN_IN_SCOPES};
use mcp_client::oauth::{self as mcp_oauth, AuthServer, Grant, PresetClient};

/// Where Entra signs users of `tenant` in.
pub fn authority(tenant: &str) -> String {
    format!(
        "https://login.microsoftonline.com/{}",
        tenant.trim().trim_matches('/')
    )
}

/// The authorization server of the app in `config`, asking for what the
/// app has been approved for.
pub fn auth_server(config: &GraphConfig) -> AuthServer {
    let authority = authority(&config.tenant);
    AuthServer {
        issuer: None,
        sends_iss: false,
        takes_cimd: false,
        authorization_endpoint: format!("{authority}/oauth2/v2.0/authorize"),
        token_endpoint: format!("{authority}/oauth2/v2.0/token"),
        registration_endpoint: None,
        scopes: SIGN_IN_SCOPES.iter().map(|s| s.to_string()).collect(),
        // Entra reads the audience from the scopes.
        resource: None,
        offline_access: true,
    }
}

/// Signs in with the app in `config` in the system browser. Must run on
/// the tokio runtime; dropping the future stops waiting.
pub async fn sign_in(config: &GraphConfig, open: impl FnOnce(&str)) -> Result<Grant> {
    let preset = PresetClient {
        client_id: config.client_id.trim().to_string(),
        redirect_port: None,
    };
    mcp_oauth::sign_in_at(
        auth_server(config),
        "Microsoft 365",
        "Girard",
        Some(&preset),
        open,
    )
    .await
    .map_err(|err| anyhow::anyhow!(explain(&format!("{err:#}"))))
}

/// Whether a sign-in error is Entra asking for an admin's approval.
pub fn needs_consent(error: &str) -> bool {
    let error = error.to_lowercase();
    [
        "aadsts65001",
        "aadsts90094",
        "aadsts90008",
        // Leaving Entra's "Need admin approval" page without approval.
        "aadsts65004",
        "declined to consent",
        "admin approval",
        "consent_required",
        "needs an admin",
    ]
    .iter()
    .any(|needle| error.contains(needle))
}

/// `error` with what to do about the AADSTS errors users of a new app
/// registration run into.
pub fn explain(error: &str) -> String {
    let lower = error.to_lowercase();
    let hint = if lower.contains("aadsts65001")
        || lower.contains("aadsts65004")
        || lower.contains("aadsts90094")
        || lower.contains("aadsts90008")
    {
        Some(
            "Your organization needs an admin to approve the app's permissions. Send them \
the admin approval link. Where users may approve permissions themselves, turning off the areas \
marked “admin” also works.",
        )
    } else if lower.contains("aadsts53003")
        || lower.contains("aadsts53000")
        || lower.contains("aadsts530003")
    {
        Some(
            "Your organization's access policies blocked this sign-in (for example, the device \
must be managed). Ask IT to allow the app, or sign in from a compliant device.",
        )
    } else if lower.contains("aadsts700016") {
        Some(
            "Entra doesn't know this application (client) ID in this tenant. Check both IDs \
on the app's Overview page.",
        )
    } else if lower.contains("aadsts90002") || lower.contains("aadsts900023") {
        Some(
            "Entra doesn't know this tenant. Use the Directory (tenant) ID from the app's Overview page.",
        )
    } else if lower.contains("aadsts7000218") || lower.contains("aadsts7000215") {
        Some(
            "The app wants a client secret. In Authentication, set “Allow public client flows” \
to Yes and save.",
        )
    } else if lower.contains("aadsts50011") || lower.contains("aadsts500113") {
        Some(
            "The redirect URI doesn't match. In Authentication, add the platform “Mobile and \
desktop applications” with the redirect URI http://localhost.",
        )
    } else if lower.contains("aadsts50020") || lower.contains("aadsts50177") {
        Some("This account isn't in the app's tenant. Sign in with your work account.")
    } else {
        None
    };
    match hint {
        Some(hint) => format!("{hint} ({error})"),
        None => error.to_string(),
    }
}

/// The delegated permissions an access token carries, from its `scp`
/// claim; `None` when the token can't be read (Microsoft may make Graph
/// tokens opaque).
pub fn granted_scopes(access_token: &str) -> Option<BTreeSet<String>> {
    let payload = access_token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    Some(
        claims["scp"]
            .as_str()?
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Area;

    #[test]
    fn auth_server_is_the_tenants_v2_endpoint() {
        let config = GraphConfig {
            tenant: " contoso.onmicrosoft.com/ ".into(),
            client_id: "abc".into(),
            areas: BTreeSet::from([Area::Mail]),
        };
        let auth = auth_server(&config);
        assert_eq!(
            auth.authorization_endpoint,
            "https://login.microsoftonline.com/contoso.onmicrosoft.com/oauth2/v2.0/authorize"
        );
        assert!(auth.token_endpoint.ends_with("/oauth2/v2.0/token"));
        assert!(auth.resource.is_none());
        assert_eq!(
            auth.scopes,
            ["https://graph.microsoft.com/.default", "offline_access"]
        );
    }

    #[test]
    fn explains_common_entra_errors() {
        assert!(needs_consent(
            "Signing in didn't work: consent_required: AADSTS65001: The user or administrator has not consented"
        ));
        assert!(needs_consent("AADSTS90094: Need admin approval"));
        assert!(needs_consent(
            "Signing in didn't work: access_denied: AADSTS65004: User declined to consent to access the app."
        ));
        assert!(explain("AADSTS65004: User declined to consent").contains("admin approval link"));
        assert!(
            explain("access_denied: AADSTS53003: Access has been blocked by Conditional Access policies.")
                .contains("access policies")
        );
        assert!(!needs_consent("AADSTS53003: blocked by Conditional Access"));
        assert!(!needs_consent(
            "Nobody finished signing in within 5 minutes"
        ));
        assert!(
            explain("invalid_client (AADSTS7000218: must contain client_assertion)")
                .contains("Allow public client flows")
        );
        assert!(explain("AADSTS50011: redirect").contains("http://localhost"));
        assert_eq!(explain("something else"), "something else");
    }

    #[test]
    fn reads_scopes_from_a_jwt() {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"scp":"Mail.Read User.Read","aud":"00000003"}"#);
        let token = format!("eyJhbGciOiJub25lIn0.{payload}.sig");
        assert_eq!(
            granted_scopes(&token),
            Some(BTreeSet::from(["Mail.Read".into(), "User.Read".into()]))
        );
        assert_eq!(granted_scopes("opaque"), None);
    }
}

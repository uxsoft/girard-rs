//! What the setup steps hand the user: the redirect URI and permissions to
//! enter in the Entra admin center, links straight to its pages, and the
//! link an admin opens to approve the app for everyone.

use std::collections::BTreeSet;

use super::{Area, auth::authority, scopes_for};

/// The redirect URI to register, on the "Mobile and desktop applications"
/// platform; Entra lets a desktop app's loopback redirect use any port.
pub const REDIRECT_URI: &str = "http://localhost";

/// Where new app registrations start.
pub const NEW_REGISTRATION_URL: &str = "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/CreateApplicationBlade/quickStartType~/null/isMSAApp~/false";

/// The list of the user's app registrations.
pub const APP_LIST_URL: &str =
    "https://entra.microsoft.com/#view/Microsoft_AAD_IAM/ActiveDirectoryMenuBlade/~/RegisteredApps";

/// A page of the app `client_id` in the Entra admin center: `Overview`,
/// `Authentication` or `CallAnAPI` (API permissions).
pub fn app_page(client_id: &str, page: &str) -> String {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return APP_LIST_URL.to_string();
    }
    format!(
        "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationMenuBlade/~/{page}/appId/{client_id}"
    )
}

/// The link a tenant admin opens to approve the app for the organization.
pub fn admin_consent_url(tenant: &str, client_id: &str) -> String {
    let tenant = if tenant.trim().is_empty() {
        "organizations"
    } else {
        tenant.trim()
    };
    format!(
        "{}/adminconsent?client_id={}",
        authority(tenant),
        client_id.trim()
    )
}

/// The delegated Microsoft Graph permissions to add, one per line, those
/// needing an admin marked.
pub fn permission_list(areas: &BTreeSet<Area>) -> String {
    scopes_for(areas)
        .iter()
        .map(|s| {
            if s.admin {
                format!("{} (needs admin approval)", s.name)
            } else {
                s.name.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Of `areas`, those with a permission only an admin can approve.
pub fn admin_areas(areas: &BTreeSet<Area>) -> Vec<Area> {
    areas
        .iter()
        .copied()
        .filter(|a| a.scopes().iter().any(|s| s.admin))
        .collect()
}

/// The permissions `areas` need that `granted` lacks.
pub fn missing_scopes(areas: &BTreeSet<Area>, granted: &BTreeSet<String>) -> Vec<&'static str> {
    scopes_for(areas)
        .into_iter()
        .filter(|s| !granted.iter().any(|g| g.eq_ignore_ascii_case(s.name)))
        .map(|s| s.name)
        .collect()
}

/// Whether `id` looks like a GUID, as Entra's tenant and client ids are.
pub fn is_guid(id: &str) -> bool {
    let id = id.trim();
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5
        && parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12])
        && id.chars().all(|c| c == '-' || c.is_ascii_hexdigit())
}

/// Why `tenant` can't be a tenant, if it can't: a GUID, a domain, or
/// `organizations`.
pub fn tenant_problem(tenant: &str) -> Option<&'static str> {
    let tenant = tenant.trim();
    if tenant.is_empty() {
        Some("Enter the Directory (tenant) ID.")
    } else if is_guid(tenant)
        || tenant.eq_ignore_ascii_case("organizations")
        || (tenant.contains('.')
            && tenant
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
    {
        None
    } else {
        Some("The tenant is a GUID or a domain such as contoso.onmicrosoft.com.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_point_at_the_app() {
        assert!(app_page(" abc ", "Authentication").ends_with("/~/Authentication/appId/abc"));
        assert_eq!(app_page("", "Overview"), APP_LIST_URL);
        assert_eq!(
            admin_consent_url("contoso.com", "abc"),
            "https://login.microsoftonline.com/contoso.com/adminconsent?client_id=abc"
        );
        assert!(admin_consent_url("", "abc").contains("/organizations/"));
    }

    #[test]
    fn lists_and_checks_permissions() {
        let areas = BTreeSet::from([Area::Mail, Area::Meetings]);
        let list = permission_list(&areas);
        assert!(list.starts_with("Mail.ReadWrite\nMail.Send\n"));
        assert!(list.contains("OnlineMeetingTranscript.Read.All (needs admin approval)"));
        assert_eq!(admin_areas(&areas), vec![Area::Meetings]);
        let granted = BTreeSet::from(["mail.readwrite".to_string(), "Mail.Send".into()]);
        assert_eq!(
            missing_scopes(&areas, &granted),
            [
                "OnlineMeetings.Read",
                "OnlineMeetingTranscript.Read.All",
                "OnlineMeetingRecording.Read.All"
            ]
        );
    }

    #[test]
    fn validates_ids() {
        assert!(is_guid("3f2c9a41-7d1e-4b8a-9c55-1e0b6f7a2d90"));
        assert!(!is_guid("3f2c9a41-7d1e-4b8a-9c55"));
        assert_eq!(tenant_problem("contoso.onmicrosoft.com"), None);
        assert_eq!(tenant_problem("organizations"), None);
        assert!(tenant_problem("").is_some());
        assert!(tenant_problem("not a tenant").is_some());
    }
}

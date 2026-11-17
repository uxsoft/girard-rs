//! People: the signed-in user, people they work with, anyone in the
//! directory, the org chart around them, presence and personal contacts.

use serde_json::{Value, json};

use super::{PEOPLE, USERS, arg_str, list, odata, opt_str, page, pick, seg, strings, top};
use crate::graph::client::{self, Request, json};

const PERSON: &str = "id,displayName,mail,userPrincipalName,jobTitle,department,officeLocation,businessPhones,mobilePhone";

/// What `User.ReadBasic.All` lets anyone read of others in the directory.
const BASIC_PERSON: &str = "id,displayName,mail,userPrincipalName";

const PERSON_KEYS: [&str; 9] = [
    "id",
    "displayName",
    "mail",
    "userPrincipalName",
    "jobTitle",
    "department",
    "officeLocation",
    "businessPhones",
    "mobilePhone",
];

/// What of another user the app may read: everything Girard shows with
/// `User.Read.All` (or when that can't be told), only the basics with
/// `User.ReadBasic.All`.
fn user_fields() -> &'static str {
    if client::allows(&USERS[1..]) {
        PERSON
    } else {
        BASIC_PERSON
    }
}

/// Searching the directory by name or address, which `User.ReadBasic.All`
/// allows.
fn directory_search(query: &str, top: String) -> Request<'static> {
    let query = query.replace('"', "");
    Request::get("users")
        .query(
            "$search",
            format!("\"displayName:{query}\" OR \"mail:{query}\""),
        )
        .query("$select", BASIC_PERSON)
        .query("$top", top)
        .query("$count", "true")
        .header("ConsistencyLevel", "eventual")
}

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "get_me" => {
            let me = json(Request::get("me").query("$select", PERSON)).await?;
            Ok(pick(&me, &PERSON_KEYS))
        }
        "find_people" => {
            let query = arg_str(args, "query")?;
            if !client::allows(PEOPLE) {
                // Without People.Read, the directory: names and addresses.
                let value = json(directory_search(&query, top(args, 10, 25))).await?;
                return Ok(list(&value, |p| pick(p, &PERSON_KEYS)));
            }
            let value = json(
                Request::get("me/people")
                    .query("$search", format!("\"{}\"", query.replace('"', "")))
                    .query("$top", top(args, 10, 25)),
            )
            .await?;
            Ok(list(&value, |p| {
                let mut out = pick(
                    p,
                    &[
                        "id",
                        "displayName",
                        "jobTitle",
                        "department",
                        "officeLocation",
                    ],
                );
                if let Some(email) = p["scoredEmailAddresses"][0]["address"].as_str() {
                    out["mail"] = email.into();
                }
                out
            }))
        }
        "get_user" => {
            let user = arg_str(args, "user")?;
            let found = json(
                Request::get(&format!("users/{}", seg(&user))).query("$select", user_fields()),
            )
            .await?;
            Ok(pick(&found, &PERSON_KEYS))
        }
        "get_manager" => {
            let path = format!("{}/manager", whose(args));
            let manager = json(Request::get(&path).query("$select", PERSON)).await?;
            Ok(pick(&manager, &PERSON_KEYS))
        }
        "get_direct_reports" => {
            let path = format!("{}/directReports", whose(args));
            let value = json(Request::get(&path).query("$select", PERSON)).await?;
            Ok(list(&value, |p| pick(p, &PERSON_KEYS)))
        }
        "get_presence" => {
            let users = strings(args, "users");
            if users.is_empty() {
                let me = json(Request::get("me/presence")).await?;
                return Ok(json!({ "items": [presence(&me, "me")] }));
            }
            // Presence is looked up by id; addresses are resolved first.
            let paths: Vec<String> = users
                .iter()
                .take(20)
                .map(|user| format!("users/{}", seg(user)))
                .collect();
            let found = futures::future::join_all(
                paths
                    .iter()
                    .map(|path| json(Request::get(path).query("$select", "id,displayName"))),
            )
            .await;
            let mut ids = Vec::new();
            let mut names = Vec::new();
            for (user, found) in users.iter().zip(found) {
                let found = found?;
                ids.push(found["id"].as_str().unwrap_or_default().to_string());
                names.push(found["displayName"].as_str().unwrap_or(user).to_string());
            }
            let value = json(Request::post(
                "communications/getPresencesByUserId",
                json!({ "ids": ids }),
            ))
            .await?;
            let items: Vec<Value> = value["value"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    let id = p["id"].as_str().unwrap_or("");
                    let name = ids
                        .iter()
                        .position(|i| i == id)
                        .map_or(id, |ix| names[ix].as_str());
                    presence(p, name)
                })
                .collect();
            Ok(json!({ "items": items }))
        }
        "list_contacts" => {
            let mut request = page(args, "me/contacts")
                .query("$top", top(args, 20, 50))
                .query(
                    "$select",
                    "id,displayName,emailAddresses,companyName,jobTitle,mobilePhone,businessPhones",
                );
            if let Some(query) = opt_str(args, "query") {
                request = request.query(
                    "$filter",
                    format!("startswith(displayName,'{}')", odata(&query)),
                );
            }
            let value = json(request).await?;
            Ok(list(&value, |c| {
                let mut out = pick(
                    c,
                    &[
                        "id",
                        "displayName",
                        "companyName",
                        "jobTitle",
                        "mobilePhone",
                        "businessPhones",
                    ],
                );
                let emails: Vec<&str> = c["emailAddresses"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["address"].as_str())
                    .collect();
                out["emails"] = emails.into();
                out
            }))
        }
        _ => Err(format!("Unknown people tool: {name}")),
    }
}

/// `me`, or the user `user` names.
fn whose(args: &Value) -> String {
    match opt_str(args, "user") {
        Some(user) => format!("users/{}", seg(&user)),
        None => "me".into(),
    }
}

fn presence(p: &Value, name: &str) -> Value {
    json!({
        "user": name,
        "availability": p["availability"],
        "activity": p["activity"],
        "statusMessage": p["statusMessage"]["message"]["content"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_search_asks_for_names_and_addresses() {
        let request = directory_search("Eva \"N\"", "10".into());
        assert_eq!(request.path, "users");
        assert!(request.query.contains(&(
            "$search",
            "\"displayName:Eva N\" OR \"mail:Eva N\"".to_string()
        )));
        assert!(
            request
                .query
                .contains(&("$select", BASIC_PERSON.to_string()))
        );
        assert_eq!(request.headers, [("ConsistencyLevel", "eventual")]);
    }
}

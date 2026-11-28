// SPDX-License-Identifier: AGPL-3.0-or-later
//! Jellyfin users made from invitations, with the server's API key (`JELLYFIN_API_KEY`).
//! Endpoints checked against Jellyfin's OpenAPI: `GET /Users`, `POST /Users/New`
//! (CreateUserByName: Name, Password), `GET /Users/{id}`, `POST /Users/{id}/Policy`,
//! `DELETE /Users/{id}`, `POST /Users/AuthenticateByName`, `POST /Sessions/Logout`.

use net::reqwest::{self, Client, Method};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::ServerConf;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct JfUser {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub policy: Option<JfPolicy>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct JfPolicy {
    #[serde(default)]
    pub is_administrator: bool,
    #[serde(default)]
    pub is_disabled: bool,
    #[serde(default = "yes")]
    pub enable_all_folders: bool,
    #[serde(default)]
    pub enabled_folders: Vec<String>,
    #[serde(default)]
    pub max_parental_rating: Option<i32>,
}

fn yes() -> bool {
    true
}

impl JfUser {
    /// A person to copy library access from: not an admin, not disabled.
    pub fn is_regular(&self) -> bool {
        self.policy
            .as_ref()
            .is_some_and(|p| !p.is_administrator && !p.is_disabled)
    }

    /// How many libraries they see (None: all) and their rating limit (None: none).
    pub fn access(&self) -> (Option<u32>, Option<i32>) {
        self.policy.as_ref().map_or((None, None), |p| {
            (
                (!p.enable_all_folders).then_some(p.enabled_folders.len() as u32),
                p.max_parental_rating,
            )
        })
    }
}

pub struct Jellyfin<'a> {
    http: &'a Client,
    server: &'a ServerConf,
    key: &'a str,
}

const CLIENT: &str = "MediaBrowser Client=\"AlwyWatch\", Device=\"AlwyWatch server\", \
                      DeviceId=\"alwywatch-server-invitations\", Version=\"1\"";

impl<'a> Jellyfin<'a> {
    pub fn new(http: &'a Client, server: &'a ServerConf, key: &'a str) -> Self {
        Self { http, server, key }
    }

    fn req(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.server.internal()))
            .header(
                "Authorization",
                format!("MediaBrowser Token=\"{}\"", self.key),
            )
            .header("Accept", "application/json")
    }

    pub async fn users(&self) -> Result<Vec<JfUser>, net::Error> {
        net::send_json(self.req(Method::GET, "/Users")).await
    }

    /// A new user with this password: its id.
    pub async fn create(&self, name: &str, password: &str) -> Result<String, net::Error> {
        let u: JfUser = net::send_json(
            self.req(Method::POST, "/Users/New")
                .json(&json!({ "Name": name, "Password": password })),
        )
        .await?;
        Ok(u.id)
    }

    /// Gives `to` the same access as `from` (libraries, ratings, downloads…), never admin and
    /// never rights over other people or the media itself.
    pub async fn copy_policy(&self, from: &str, to: &str) -> Result<(), net::Error> {
        let get = async |id: &str| -> Result<Value, net::Error> {
            let u: Value = net::send_json(
                self.req(Method::GET, &format!("/Users/{}", net::percent_encode(id))),
            )
            .await?;
            u.get("Policy")
                .cloned()
                .filter(Value::is_object)
                .ok_or(net::Error::Status { status: 502 })
        };
        let mut p = get(from).await?;
        let own = get(to).await?;
        let o = p
            .as_object_mut()
            .ok_or(net::Error::Status { status: 502 })?;
        for (k, v) in [
            ("IsAdministrator", false),
            ("IsDisabled", false),
            ("IsHidden", true),
            ("EnableContentDeletion", false),
            ("EnableRemoteControlOfOtherUsers", false),
            ("EnableSharedDeviceControl", false),
            ("EnableCollectionManagement", false),
            ("EnableSubtitleManagement", false),
            ("EnableLiveTvManagement", false),
            ("EnableAllDevices", true),
        ] {
            o.insert(k.into(), v.into());
        }
        o.insert("InvalidLoginAttemptCount".into(), 0.into());
        o.insert(
            "EnableContentDeletionFromFolders".into(),
            Value::Array(vec![]),
        );
        o.insert("EnabledDevices".into(), Value::Array(vec![]));
        // Required by Jellyfin; the new user's own (the built-in providers).
        for k in ["AuthenticationProviderId", "PasswordResetProviderId"] {
            if let Some(v) = own
                .get(k)
                .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            {
                o.insert(k.into(), v.clone());
            }
        }
        send_empty(
            self.req(
                Method::POST,
                &format!("/Users/{}/Policy", net::percent_encode(to)),
            )
            .json(&p),
        )
        .await
    }

    pub async fn delete(&self, id: &str) -> Result<(), net::Error> {
        send_empty(self.req(
            Method::DELETE,
            &format!("/Users/{}", net::percent_encode(id)),
        ))
        .await
    }

    /// Signs in as the new user once (to learn who they are the way every sign-in does), then
    /// ends that session: the server keeps no token.
    pub async fn sign_in_once(&self, name: &str, password: &str) -> Result<String, net::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Auth {
            access_token: String,
        }
        let a: Auth = net::send_json(
            self.http
                .post(format!(
                    "{}/Users/AuthenticateByName",
                    self.server.internal()
                ))
                .header("Authorization", CLIENT)
                .header("Accept", "application/json")
                .json(&json!({ "Username": name, "Pw": password })),
        )
        .await?;
        Ok(a.access_token)
    }

    pub async fn sign_out(&self, token: &str) {
        let _ = send_empty(
            self.http
                .post(format!("{}/Sessions/Logout", self.server.internal()))
                .header("Authorization", format!("{CLIENT}, Token=\"{token}\"")),
        )
        .await;
    }
}

async fn send_empty(req: reqwest::RequestBuilder) -> Result<(), net::Error> {
    net::send(req).await.map(|_| ())
}

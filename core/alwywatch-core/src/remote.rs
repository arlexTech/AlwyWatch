// SPDX-License-Identifier: AGPL-3.0-or-later
//! Play on the TV (`keep_service::remote`): the TV side listens and reports, the phone side
//! lists the person's TVs, starts a title on one and controls it. Through the AlwyWatch server
//! this profile is connected to, and directly when the phone and the TV share a network
//! (`remote_direct.rs`): commands and states then skip the server.

use keep_service::remote::{
    RemoteAction, RemoteCommand, RemoteCommands, RemoteDevice, RemoteKey, RemoteReport, RemoteState,
};

use crate::app::Core;
use crate::{AlwyWatch, Result};

/// Where a TV plays a Play command: one of its accounts and the item there.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RemotePlay {
    pub account_id: String,
    pub item_id: String,
    /// Where to start (ms); None: where this account's server says (resume or start).
    pub position_ms: Option<i64>,
}

#[uniffi::export]
impl AlwyWatch {
    /// This TV's id for Play on the TV: stable for the install and the profile.
    pub fn remote_device_id(&self) -> String {
        format!("{}-{}", self.core.client.device_id, self.core.profile)
    }

    /// TV: commands past `after` (0 the first time: the answer then only sets `last_seq`), as
    /// soon as there are any or after about 25 s. Call it in a loop while AlwyWatch is open on
    /// the TV with this profile: it is also how the person's phones see the TV. `name` is what
    /// the phones show ("Living room TV").
    pub async fn remote_listen(&self, name: String, after: u64) -> Result<RemoteCommands> {
        let device = self.remote_device_id();
        self.run(|c| async move {
            let keep = c.keep()?;
            // A TV just there: only the server says where its queue stands.
            if after == 0 {
                let r = keep.remote_listen(&device, &name, after).await?;
                c.direct_listened(&keep, &device, &r).await;
                return Ok(r);
            }
            tokio::select! {
                r = keep.remote_listen(&device, &name, after) => {
                    let r = r?;
                    c.direct_listened(&keep, &device, &r).await;
                    Ok(r)
                }
                // From a phone on this network: at once, the server's queue unchanged.
                commands = c.direct.tv_commands() => Ok(RemoteCommands {
                    last_seq: after,
                    commands,
                    now_ms: 0,
                    direct: true,
                }),
            }
        })
        .await
    }

    /// TV: what it plays now (an empty title: nothing). Send it on every change, and every
    /// few seconds while playing.
    pub async fn remote_report(&self, report: RemoteReport) -> Result<()> {
        let device = self.remote_device_id();
        // The phones linked directly first: they don't wait for the server.
        self.core.direct.tv_report(&report);
        self.run(|c| async move { Ok(c.keep()?.remote_report(&device, &report).await?) })
            .await
    }

    /// TV: no longer there (the app goes to the background, or another profile opens).
    pub async fn remote_leave(&self) -> Result<()> {
        let device = self.remote_device_id();
        self.core.direct.tv_stop();
        self.run(|c| async move { Ok(c.keep()?.remote_leave(&device).await?) })
            .await
    }

    /// TV: where to play a Play command: the same item when this profile is signed in to the
    /// phone's server, else the same title found on another of its servers (by TMDB/IMDB/TVDB
    /// ids, then by name). None: on none of them.
    pub async fn remote_resolve(&self, command: RemoteCommand) -> Result<Option<RemotePlay>> {
        let accounts = self.accounts()?;
        let position_ms = command.position_ms;
        if let (Some(server), Some(item)) = (&command.server_id, &command.item_id)
            && let Some(a) = accounts.iter().find(|a| &a.server_id == server)
        {
            return Ok(Some(RemotePlay {
                account_id: a.id.clone(),
                item_id: item.clone(),
                position_ms,
            }));
        }
        let Some(media) = command.media else {
            return Ok(None);
        };
        for a in accounts {
            let account_id = a.id.clone();
            let m = media.clone();
            let found = self
                .run(|c| async move { c.together_find_on(&account_id, &m).await })
                .await;
            if let Ok(Some(item_id)) = found {
                return Ok(Some(RemotePlay {
                    account_id: a.id,
                    item_id,
                    // Another server: its own resume point, not the phone's.
                    position_ms: None,
                }));
            }
        }
        Ok(None)
    }

    /// Phone: my TVs there now (AlwyWatch open on them with my profile).
    pub async fn remote_devices(&self) -> Result<Vec<RemoteDevice>> {
        self.run(|c| async move {
            let entries = c.keep()?.remote_devices().await?;
            // How to reach each directly stays in the core.
            c.direct.phone_devices(&entries);
            Ok(entries.into_iter().map(|e| e.device).collect())
        })
        .await
    }

    /// Phone: plays `item_id` of `account_id` on the TV `device_id`, from `position_ms` (None:
    /// where the TV's server says).
    pub async fn remote_play(
        &self,
        device_id: String,
        account_id: String,
        item_id: String,
        position_ms: Option<i64>,
    ) -> Result<()> {
        let server_id = self
            .accounts()?
            .into_iter()
            .find(|a| a.id == account_id)
            .map(|a| a.server_id);
        self.run(|c| async move {
            let media = c.together_media(&account_id, &item_id).await?;
            let command = RemoteCommand {
                seq: 0,
                action: RemoteAction::Play,
                media: Some(media),
                server_id,
                item_id: Some(item_id),
                position_ms,
                index: None,
                offset_ms: None,
                key: None,
            };
            c.remote_send(&device_id, &command).await
        })
        .await
    }

    /// Phone: pause, resume, seek (`position_ms`), stop, audio or subtitles (`index`; None
    /// with Subtitles: off) on the TV `device_id`.
    pub async fn remote_control(
        &self,
        device_id: String,
        action: RemoteAction,
        position_ms: Option<i64>,
        index: Option<i32>,
    ) -> Result<()> {
        let command = RemoteCommand {
            seq: 0,
            action,
            media: None,
            server_id: None,
            item_id: None,
            position_ms,
            index,
            offset_ms: None,
            key: None,
        };
        self.run(|c| async move { c.remote_send(&device_id, &command).await })
            .await
    }

    /// Phone: the subtitle (`audio` false) or audio offset of what the TV `device_id` plays,
    /// in ms (positive: later).
    pub async fn remote_offset(
        &self,
        device_id: String,
        audio: bool,
        offset_ms: i32,
    ) -> Result<()> {
        let command = RemoteCommand {
            seq: 0,
            action: if audio {
                RemoteAction::AudioOffset
            } else {
                RemoteAction::SubtitleOffset
            },
            media: None,
            server_id: None,
            item_id: None,
            position_ms: None,
            index: None,
            offset_ms: Some(offset_ms),
            key: None,
        };
        self.run(|c| async move { c.remote_send(&device_id, &command).await })
            .await
    }

    /// Phone: presses `key` on the TV `device_id` (its menus, while nothing plays).
    pub async fn remote_key(&self, device_id: String, key: RemoteKey) -> Result<()> {
        let command = RemoteCommand {
            seq: 0,
            action: RemoteAction::Key,
            media: None,
            server_id: None,
            item_id: None,
            position_ms: None,
            index: None,
            offset_ms: None,
            key: Some(key),
        };
        self.run(|c| async move { c.remote_send(&device_id, &command).await })
            .await
    }

    /// Phone: the TV's state once its `version` differs from `after` (0 the first time), or
    /// after about 25 s. Loop on it while the remote is open; `NotFound`: the TV is gone.
    pub async fn remote_state(&self, device_id: String, after: u64) -> Result<RemoteState> {
        self.run(|c| async move {
            if let Some(s) = c.direct.phone_state(&device_id, after).await {
                return Ok(s);
            }
            Ok(c.keep()?.remote_state(&device_id, after).await?)
        })
        .await
    }
}

impl Core {
    /// Phone: a command to a TV, directly when it can be, else through the server.
    async fn remote_send(&self, device_id: &str, command: &RemoteCommand) -> Result<()> {
        if self.direct.phone_command(device_id, command).await {
            return Ok(());
        }
        Ok(self.keep()?.remote_command(device_id, command).await?)
    }

    /// TV: after a listen answer, the server's time for the direct states, and the direct
    /// link's address sent when the server doesn't have it (older servers: neither).
    async fn direct_listened(
        &self,
        keep: &keep_service::KeepClient,
        device: &str,
        r: &RemoteCommands,
    ) {
        if r.now_ms == 0 {
            return;
        }
        // Sent when the server doesn't have it, or has an earlier run's (the app restarted
        // while the TV was still listed).
        if let Some((info, fresh)) = self.direct.tv_start(keep.base_url()).await
            && (fresh || !r.direct)
        {
            let _ = keep.remote_direct(device, &info).await;
        }
        self.direct.tv_clock(r.now_ms);
    }
}

/// Where a dashboard stream is now (ms), see `Stream::position_now`.
#[uniffi::export]
pub fn dash_stream_position(
    stream: &keep_service::dashboard::Stream,
    now_ms: i64,
    shown: Option<i64>,
) -> i64 {
    stream.position_now(now_ms, shown)
}

/// Where a TV's title is now (ms): its report moved on while it plays.
#[uniffi::export]
pub fn remote_position_now(state: &RemoteState) -> i64 {
    state.position_now()
}

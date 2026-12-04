//! An interactive SSH shell channel. Bytes are passed through untouched.

use super::session::ClientHandler;
use anyhow::{anyhow, Result};
use russh::client::{self, Handle};
use russh::{Channel, ChannelMsg};

pub struct Pty {
    channel: Channel<client::Msg>,
}

impl Pty {
    pub async fn open(handle: &Handle<ClientHandler>, cols: u16, rows: u16) -> Result<Self> {
        let channel = handle
            .channel_open_session()
            .await
            .map_err(|e| anyhow!("could not open PTY channel: {e}"))?;
        channel
            .request_pty(true, "xterm-256color", cols as u32, rows as u32, 0, 0, &[])
            .await
            .map_err(|e| anyhow!("PTY request failed: {e}"))?;
        channel
            .request_shell(true)
            .await
            .map_err(|e| anyhow!("shell request failed: {e}"))?;
        Ok(Self { channel })
    }

    pub async fn write(&self, data: &[u8]) -> Result<()> {
        self.channel
            .data(&data[..])
            .await
            .map_err(|e| anyhow!("could not write to PTY: {e}"))
    }

    pub async fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        self.channel
            .window_change(cols as u32, rows as u32, 0, 0)
            .await
            .map_err(|e| anyhow!("could not resize PTY: {e}"))
    }

    /// One chunk of raw server output, or `None` when the shell is gone.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.channel.wait().await {
                Some(ChannelMsg::Data { data }) => return Some(data.to_vec()),
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => return None,
                Some(_) => continue,
            }
        }
    }
}

//! An interactive SSH shell channel. Bytes are passed through untouched.
//!
//! The russh channel is split into independent read/write halves, each behind
//! its own mutex. A pending `recv` (the shell sitting at an idle prompt) holds
//! only the reader, so `write` and `resize` never block behind it.

use super::session::ClientHandler;
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use russh::client::{self, Handle};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf};
use tokio::sync::Mutex;

/// The receive side of a PTY. Abstracted so tests can supply a duplex stream.
#[async_trait]
trait ChunkReader: Send {
    /// One chunk of raw server output, or `None` when the shell is gone.
    async fn next_chunk(&mut self) -> Option<Vec<u8>>;
}

/// The send side of a PTY. Abstracted so tests can supply a duplex stream.
#[async_trait]
trait ChunkWriter: Send {
    async fn write_chunk(&mut self, data: &[u8]) -> Result<()>;
    async fn resize(&mut self, cols: u16, rows: u16) -> Result<()>;
    /// Ask the server to close the channel, ending the remote shell.
    async fn close_channel(&mut self) -> Result<()>;
}

#[async_trait]
impl ChunkReader for ChannelReadHalf {
    async fn next_chunk(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.wait().await {
                Some(ChannelMsg::Data { data }) => return Some(data.to_vec()),
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => return None,
                Some(_) => continue,
            }
        }
    }
}

#[async_trait]
impl ChunkWriter for ChannelWriteHalf<client::Msg> {
    async fn write_chunk(&mut self, data: &[u8]) -> Result<()> {
        self.data(data)
            .await
            .map_err(|e| anyhow!("could not write to PTY: {e}"))
    }

    async fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        self.window_change(cols as u32, rows as u32, 0, 0)
            .await
            .map_err(|e| anyhow!("could not resize PTY: {e}"))
    }

    async fn close_channel(&mut self) -> Result<()> {
        self.close()
            .await
            .map_err(|e| anyhow!("could not close PTY channel: {e}"))
    }
}

pub struct Pty {
    reader: Mutex<Box<dyn ChunkReader>>,
    writer: Mutex<Box<dyn ChunkWriter>>,
}

impl Pty {
    pub async fn open(handle: &Handle<ClientHandler>, cols: u16, rows: u16) -> Result<Self> {
        let channel = handle.channel_open_session().await.map_err(|e| {
            anyhow!(
                "could not open PTY channel: {e} \
                 (the server may have reached its session limit, e.g. OpenSSH MaxSessions; \
                 close unused tabs)"
            )
        })?;
        if let Err(e) = channel
            .request_pty(true, "xterm-256color", cols as u32, rows as u32, 0, 0, &[])
            .await
        {
            let _ = channel.close().await;
            return Err(anyhow!("PTY request failed: {e}"));
        }
        if let Err(e) = channel.request_shell(true).await {
            let _ = channel.close().await;
            return Err(anyhow!("shell request failed: {e}"));
        }
        let (reader, writer) = channel.split();
        Ok(Self::from_halves(reader, writer))
    }

    fn from_halves<R, W>(reader: R, writer: W) -> Self
    where
        R: ChunkReader + 'static,
        W: ChunkWriter + 'static,
    {
        Self {
            reader: Mutex::new(Box::new(reader)),
            writer: Mutex::new(Box::new(writer)),
        }
    }

    pub async fn write(&self, data: &[u8]) -> Result<()> {
        self.writer.lock().await.write_chunk(data).await
    }

    pub async fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        self.writer.lock().await.resize(cols, rows).await
    }

    /// Close the channel so the server-side shell exits. The PTY is unusable
    /// afterwards and a pending [`recv`](Self::recv) returns `None`.
    pub async fn close(&self) -> Result<()> {
        self.writer.lock().await.close_channel().await
    }

    /// One chunk of raw server output, or `None` when the shell is gone.
    ///
    /// Takes `&self` so the reader can be locked independently of the writer.
    pub async fn recv(&self) -> Option<Vec<u8>> {
        self.reader.lock().await.next_chunk().await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use anyhow::anyhow;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    use super::*;

    struct DuplexReader(tokio::io::ReadHalf<DuplexStream>);

    #[async_trait]
    impl ChunkReader for DuplexReader {
        async fn next_chunk(&mut self) -> Option<Vec<u8>> {
            let mut buf = [0u8; 64];
            match self.0.read(&mut buf).await {
                Ok(0) | Err(_) => None,
                Ok(n) => Some(buf[..n].to_vec()),
            }
        }
    }

    struct DuplexWriter(tokio::io::WriteHalf<DuplexStream>);

    #[async_trait]
    impl ChunkWriter for DuplexWriter {
        async fn write_chunk(&mut self, data: &[u8]) -> Result<()> {
            self.0.write_all(data).await.map_err(|e| anyhow!("{e}"))
        }

        async fn resize(&mut self, _cols: u16, _rows: u16) -> Result<()> {
            Ok(())
        }

        async fn close_channel(&mut self) -> Result<()> {
            self.0.shutdown().await.map_err(|e| anyhow!("{e}"))
        }
    }

    /// A read pending on an idle PTY holds the reader lock only; a write must
    /// still make progress (the actual deadlock that froze typing at a prompt).
    #[tokio::test]
    async fn write_is_not_blocked_by_a_pending_recv() {
        let (client, mut server) = tokio::io::duplex(64);
        let (reader, writer) = tokio::io::split(client);
        let pty = Pty::from_halves(DuplexReader(reader), DuplexWriter(writer));

        // Start a read that stays pending: nothing has been sent from the server.
        let mut recv = Box::pin(pty.recv());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut recv)
                .await
                .is_err(),
            "recv should stay pending while the reader is idle"
        );

        // The reader lock is still held by `recv`; the write must not wait on it.
        tokio::time::timeout(Duration::from_secs(1), pty.write(b"ping"))
            .await
            .expect("write blocked behind a pending read")
            .unwrap();

        let mut got = [0u8; 4];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ping");

        // Server output still wakes the pending read.
        server.write_all(b"pong").await.unwrap();
        let chunk = tokio::time::timeout(Duration::from_secs(1), &mut recv)
            .await
            .expect("recv did not wake after server data")
            .unwrap();
        assert_eq!(chunk.as_slice(), b"pong");
    }

    /// Closing the PTY must shut the channel down, not just drop our handle:
    /// the server has to see EOF so the remote shell exits.
    #[tokio::test]
    async fn close_shuts_down_the_channel() {
        let (client, mut server) = tokio::io::duplex(64);
        let (reader, writer) = tokio::io::split(client);
        let pty = Pty::from_halves(DuplexReader(reader), DuplexWriter(writer));

        pty.close().await.unwrap();

        let mut buf = [0u8; 8];
        let n = tokio::time::timeout(Duration::from_secs(1), server.read(&mut buf))
            .await
            .expect("server read did not finish after close")
            .unwrap();
        assert_eq!(n, 0, "server must see EOF after the channel is closed");
    }
}

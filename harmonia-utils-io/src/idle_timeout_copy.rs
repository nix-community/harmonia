// SPDX-FileCopyrightText: 2026 harmonia
// SPDX-License-Identifier: MIT

//! [`tokio::io::copy_buf`], but a stalled read, write, or flush times out
//! instead of hanging forever.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use pin_project_lite::pin_project;
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio::time::{Instant, Sleep, sleep};

/// Default for [`copy_buf_with_idle_timeout`].
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

fn timed_out(idle_timeout: Duration) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("no progress for {idle_timeout:?}"),
    )
}

pin_project! {
    struct CopyBufWithIdleTimeout<'a, R: ?Sized, W: ?Sized> {
        reader: &'a mut R,
        writer: &'a mut W,
        idle_timeout: Duration,
        copied: u64,
        need_flush: bool,
        reached_eof: bool,
        #[pin]
        deadline: Sleep,
    }
}

/// Like [`tokio::io::copy_buf`], but fails with [`io::ErrorKind::TimedOut`]
/// if a read, write, or flush (including the final flush at EOF) makes no
/// progress within `idle_timeout`. The deadline resets on every chunk, so
/// a large but healthy transfer is never cut off; only one that goes fully
/// silent is.
///
/// Like `copy_buf`, this flushes `writer` while waiting for more input
/// (rather than only at EOF), so a reader that depends on already-written
/// output actually reaching its destination does not deadlock.
pub fn copy_buf_with_idle_timeout<'a, R, W>(
    reader: &'a mut R,
    writer: &'a mut W,
    idle_timeout: Duration,
) -> impl Future<Output = io::Result<u64>> + 'a
where
    R: AsyncBufRead + Unpin + ?Sized,
    W: AsyncWrite + Unpin + ?Sized,
{
    CopyBufWithIdleTimeout {
        reader,
        writer,
        idle_timeout,
        copied: 0,
        need_flush: false,
        reached_eof: false,
        deadline: sleep(idle_timeout),
    }
}

impl<R, W> Future for CopyBufWithIdleTimeout<'_, R, W>
where
    R: AsyncBufRead + Unpin + ?Sized,
    W: AsyncWrite + Unpin + ?Sized,
{
    type Output = io::Result<u64>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        loop {
            let mut this = self.as_mut().project();

            if *this.reached_eof {
                return match Pin::new(&mut *this.writer).poll_flush(cx) {
                    Poll::Ready(Ok(())) => Poll::Ready(Ok(*this.copied)),
                    Poll::Ready(Err(err)) => Poll::Ready(Err(err)),
                    Poll::Pending => poll_deadline(this.deadline, cx, *this.idle_timeout),
                };
            }

            match Pin::new(&mut *this.reader).poll_fill_buf(cx) {
                Poll::Ready(Ok([])) => {
                    *this.reached_eof = true;
                    this.deadline
                        .as_mut()
                        .reset(Instant::now() + *this.idle_timeout);
                    // Loop back around into the reached_eof branch above,
                    // now with a fresh deadline for the flush alone.
                }
                Poll::Ready(Ok(buf)) => match Pin::new(&mut *this.writer).poll_write(cx, buf) {
                    Poll::Ready(Ok(0)) => {
                        return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                    }
                    Poll::Ready(Ok(n)) => {
                        Pin::new(&mut *this.reader).consume(n);
                        *this.copied += n as u64;
                        *this.need_flush = true;
                        this.deadline
                            .as_mut()
                            .reset(Instant::now() + *this.idle_timeout);
                    }
                    Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                    Poll::Pending => return poll_deadline(this.deadline, cx, *this.idle_timeout),
                },
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Pending => {
                    // Mirrors tokio::io::copy_buf: flush already-written
                    // output while there is nothing new to read yet, so a
                    // reader that will not produce more until the writer
                    // side is flushed (a request/response pair sharing one
                    // connection) cannot deadlock against this copy.
                    if *this.need_flush {
                        match Pin::new(&mut *this.writer).poll_flush(cx) {
                            Poll::Ready(Ok(())) => {
                                *this.need_flush = false;
                                this.deadline
                                    .as_mut()
                                    .reset(Instant::now() + *this.idle_timeout);
                            }
                            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                            Poll::Pending => {}
                        }
                    }
                    return poll_deadline(this.deadline, cx, *this.idle_timeout);
                }
            }
        }
    }
}

/// Checks the idle deadline when every other operation this poll could
/// make progress on is `Pending`. `Poll::Pending` here means the deadline
/// itself has not elapsed yet, and has registered this task to be polled
/// again when it does (same as any other timer).
fn poll_deadline(
    deadline: Pin<&mut Sleep>,
    cx: &mut Context<'_>,
    idle_timeout: Duration,
) -> Poll<io::Result<u64>> {
    match deadline.poll(cx) {
        Poll::Ready(()) => Poll::Ready(Err(timed_out(idle_timeout))),
        Poll::Pending => Poll::Pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncRead, AsyncWriteExt as _, BufReader, simplex};
    use tokio::time::Instant as TokioInstant;

    #[tokio::test]
    async fn copies_like_copy_buf_when_healthy() {
        let mut reader: &[u8] = b"hello idle timeout";
        let mut writer: Vec<u8> = vec![];
        let n = copy_buf_with_idle_timeout(&mut reader, &mut writer, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(n as usize, writer.len());
        assert_eq!(writer, b"hello idle timeout");
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_when_reader_goes_silent() {
        // write_half stays open; dropping it would signal EOF instead.
        let (read_half, mut write_half) = simplex(64);
        let mut read_half = BufReader::new(read_half);
        write_half.write_all(b"partial").await.unwrap();

        let mut writer: Vec<u8> = vec![];
        let start = TokioInstant::now();
        let result =
            copy_buf_with_idle_timeout(&mut read_half, &mut writer, Duration::from_secs(30)).await;

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(start.elapsed(), Duration::from_secs(30));
        assert_eq!(writer, b"partial");
    }

    #[tokio::test(start_paused = true)]
    async fn survives_a_slow_transfer_far_longer_than_the_idle_timeout() {
        const CHUNK_DELAY: Duration = Duration::from_secs(5);
        const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
        const CHUNKS: usize = 50; // 50 * 5s = 250s, 25x IDLE_TIMEOUT

        let (read_half, mut write_half) = simplex(64);
        let mut read_half = BufReader::new(read_half);

        let feeder = tokio::spawn(async move {
            for i in 0..CHUNKS {
                tokio::time::sleep(CHUNK_DELAY).await;
                write_half.write_all(&[i as u8]).await.unwrap();
            }
            // SimplexStream ties EOF to shutdown, not to Drop.
            write_half.shutdown().await.unwrap();
        });

        let mut writer: Vec<u8> = vec![];
        let start = TokioInstant::now();
        let n = copy_buf_with_idle_timeout(&mut read_half, &mut writer, IDLE_TIMEOUT)
            .await
            .unwrap();
        feeder.await.unwrap();

        assert_eq!(n as usize, CHUNKS);
        assert_eq!(writer, (0..CHUNKS).map(|i| i as u8).collect::<Vec<_>>());
        assert_eq!(start.elapsed(), CHUNK_DELAY * CHUNKS as u32);
    }

    /// Shared state between [`FlushGatedWriter`] and
    /// [`DependsOnFlushedReader`]: how many bytes have actually been
    /// flushed, plus a registered waker so the reader can park properly
    /// (not busy-spin) until the writer flushes. A test double that
    /// busy-spins would defeat paused-time auto-advance and hang the test
    /// outright if this behavior ever regressed, instead of failing it
    /// cleanly on the idle timeout.
    #[derive(Default)]
    struct FlushSignal {
        flushed_count: usize,
        waker: Option<std::task::Waker>,
    }

    /// A writer that only makes bytes observable on an explicit flush,
    /// standing in for anything that buffers rather than forwarding each
    /// `write` immediately (exactly what `need_flush` exists to handle).
    struct FlushGatedWriter {
        pending: Vec<u8>,
        signal: Arc<Mutex<FlushSignal>>,
    }

    impl AsyncWrite for FlushGatedWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.get_mut().pending.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            let mut signal = this.signal.lock().unwrap();
            signal.flushed_count += this.pending.len();
            this.pending.clear();
            if let Some(waker) = signal.waker.take() {
                waker.wake();
            }
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.poll_flush(cx)
        }
    }

    /// A reader whose byte at `next_index` only becomes available once
    /// that many bytes have already been flushed by the writer: each byte
    /// depends on the previous one having actually reached its
    /// destination, the way a request/response peer would.
    struct DependsOnFlushedReader {
        input: &'static [u8],
        next_index: usize,
        signal: Arc<Mutex<FlushSignal>>,
    }

    impl AsyncRead for DependsOnFlushedReader {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            if this.next_index >= this.input.len() {
                return Poll::Ready(Ok(())); // EOF
            }
            let mut signal = this.signal.lock().unwrap();
            if signal.flushed_count < this.next_index {
                signal.waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            drop(signal);
            buf.put_slice(&this.input[this.next_index..this.next_index + 1]);
            this.next_index += 1;
            Poll::Ready(Ok(()))
        }
    }

    const DEPENDS_ON_FLUSHED_INPUT: &[u8] = &[1, 2, 3, 4, 5];

    #[tokio::test(start_paused = true)]
    async fn flushes_while_reader_is_pending_so_a_dependent_reader_does_not_deadlock() {
        let signal = Arc::new(Mutex::new(FlushSignal::default()));
        let mut reader = BufReader::new(DependsOnFlushedReader {
            input: DEPENDS_ON_FLUSHED_INPUT,
            next_index: 0,
            signal: Arc::clone(&signal),
        });
        let mut writer = FlushGatedWriter {
            pending: Vec::new(),
            signal: Arc::clone(&signal),
        };

        let n = copy_buf_with_idle_timeout(&mut reader, &mut writer, Duration::from_secs(5))
            .await
            .unwrap();

        assert_eq!(n as usize, DEPENDS_ON_FLUSHED_INPUT.len());
        assert_eq!(
            signal.lock().unwrap().flushed_count,
            DEPENDS_ON_FLUSHED_INPUT.len()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_when_the_final_flush_stalls() {
        struct NeverFlushes;

        impl AsyncWrite for NeverFlushes {
            fn poll_write(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                Poll::Ready(Ok(buf.len()))
            }

            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Pending
            }

            fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Pending
            }
        }

        let mut reader: &[u8] = b"done after this";
        let mut writer = NeverFlushes;
        let start = TokioInstant::now();
        let result =
            copy_buf_with_idle_timeout(&mut reader, &mut writer, Duration::from_secs(45)).await;

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(start.elapsed(), Duration::from_secs(45));
    }
}

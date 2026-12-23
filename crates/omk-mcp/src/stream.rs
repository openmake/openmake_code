//! 줄 단위 JSON 전송(stdio) — 읽기·쓰기 스트림 한 쌍 위에서 돈다. 자식 프로세스는 `process` 가 맡는다.
//!
//! - 요청은 id 로 짝을 찾는다. 이미 버린 요청의 늦은 답은 무시한다.
//! - 부르는 쪽이 future 를 버리면(취소·시간 초과) `notifications/cancelled` 를 보낸다.
//! - 줄이 상한을 넘으면 연결을 닫는다. 메시지가 아닌 줄은 건너뛰되(stdout 에 안내 글을 찍는 서버가 있다) 많으면 닫는다.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::error::McpError;
use crate::limits::Limits;
use crate::rpc::{self, Incoming, Outcome};

const JUNK_LINES_MAX: usize = 100;
const QUEUE: usize = 32;

#[derive(Default)]
struct Pending {
    waiting: HashMap<u64, oneshot::Sender<Outcome>>,
    /// 닫힌 까닭 — 있으면 새 요청을 받지 않는다.
    closed: Option<McpError>,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Pending>,
    /// 서버의 요청에 답해도 되는 판(옛 판)인가. 현재 판은 클라이언트가 응답을 쓰지 못하게 한다.
    answers: AtomicBool,
}

impl Shared {
    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn close(&self, why: McpError) {
        let mut p = self.pending();
        let why = p.closed.get_or_insert(why).clone();
        for (_, tx) in p.waiting.drain() {
            let _ = tx.send(Err(why.clone().into()));
        }
    }
}

pub(crate) struct StreamWire {
    tx: mpsc::Sender<Vec<u8>>,
    shared: Arc<Shared>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

/// 기다리는 자리를 치우고, 보낸 뒤에 버려졌으면 취소를 알린다.
struct Waiting<'a> {
    wire: &'a StreamWire,
    id: u64,
    cancel: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let unanswered = self
            .wire
            .shared
            .pending()
            .waiting
            .remove(&self.id)
            .is_some();
        if unanswered && self.cancel {
            // 줄이 가득 찼으면 서버가 읽지 않는 중이다 — 알리지 못해도 기다리지 않는다.
            let _ = self.wire.tx.try_send(rpc::cancelled(self.id));
        }
    }
}

impl StreamWire {
    pub(crate) fn new<R, W>(reader: R, writer: W, limits: &Limits) -> StreamWire
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel(QUEUE);
        let read = read_loop(
            BufReader::new(reader),
            Arc::clone(&shared),
            tx.clone(),
            limits.message_max_bytes,
        );
        StreamWire {
            reader: tokio::spawn(read),
            writer: tokio::spawn(write_loop(writer, rx, Arc::clone(&shared))),
            tx,
            shared,
        }
    }

    pub(crate) fn answer_requests(&self) {
        self.shared.answers.store(true, Ordering::Relaxed);
    }

    pub(crate) async fn exchange(&self, id: u64, body: Vec<u8>, cancellable: bool) -> Outcome {
        let (tx, rx) = oneshot::channel();
        {
            let mut p = self.shared.pending();
            if let Some(why) = &p.closed {
                return Err(why.clone().into());
            }
            p.waiting.insert(id, tx);
        }
        let mut waiting = Waiting {
            wire: self,
            id,
            cancel: false,
        };
        self.send(body).await?;
        waiting.cancel = cancellable;
        rx.await.unwrap_or(Err(McpError::Closed.into()))
    }

    pub(crate) async fn send(&self, body: Vec<u8>) -> Result<(), McpError> {
        self.tx.send(body).await.map_err(|_| McpError::Closed)
    }

    /// 서버의 stdin 을 닫는다 — 규격의 끝내기 신호. 읽기는 이어 간다(서버가 남은 출력을 쓰다 막히지 않게).
    pub(crate) async fn close_input(&mut self) {
        self.shared.close(McpError::Closed);
        self.writer.abort();
        let _ = (&mut self.writer).await;
    }
}

impl Drop for StreamWire {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

async fn write_loop<W: AsyncWrite + Unpin>(
    mut w: W,
    mut rx: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) {
    while let Some(mut line) = rx.recv().await {
        line.push(b'\n');
        if w.write_all(&line).await.is_err() || w.flush().await.is_err() {
            shared.close(McpError::Closed);
            return;
        }
    }
}

/// 다음 줄(줄 끝 제외). 끝이면 `None` — 줄 끝 없이 남은 것은 버린다.
async fn next_line<R: AsyncBufRead + Unpin>(
    r: &mut R,
    max: usize,
) -> Result<Option<Vec<u8>>, McpError> {
    let mut line = Vec::new();
    loop {
        let chunk = r.fill_buf().await.map_err(|_| McpError::Closed)?;
        if chunk.is_empty() {
            return Ok(None);
        }
        let end = chunk.iter().position(|b| *b == b'\n');
        let take = end.unwrap_or(chunk.len());
        if line.len() + take > max {
            return Err(McpError::MessageTooLarge);
        }
        line.extend_from_slice(&chunk[..take]);
        r.consume(take + usize::from(end.is_some()));
        if end.is_some() {
            return Ok(Some(line));
        }
    }
}

async fn read_loop<R: AsyncBufRead + Unpin>(
    mut r: R,
    shared: Arc<Shared>,
    tx: mpsc::Sender<Vec<u8>>,
    max: usize,
) {
    let mut junk = 0;
    let why = loop {
        let line = match next_line(&mut r, max).await {
            Ok(Some(l)) => l,
            Ok(None) => break McpError::Closed,
            Err(e) => break e,
        };
        if line.trim_ascii().is_empty() {
            continue;
        }
        let Ok(messages) = rpc::parse(&line) else {
            junk += 1;
            if junk > JUNK_LINES_MAX {
                break McpError::Protocol("stdout 에 JSON-RPC 가 아닌 줄이 너무 많습니다");
            }
            continue;
        };
        for m in messages {
            match m {
                Incoming::Response {
                    id: Some(id),
                    outcome,
                } => {
                    let waiting = shared.pending().waiting.remove(&id);
                    if let Some(w) = waiting {
                        let _ = w.send(outcome);
                    }
                }
                Incoming::Request { id, method } if shared.answers.load(Ordering::Relaxed) => {
                    // 서버가 요청만 쏟아 내고 읽지 않으면 버린다 — 읽기가 막히지 않게.
                    let _ = tx.try_send(rpc::reply(&id, &method));
                }
                _ => {}
            }
        }
    };
    shared.close(why);
}

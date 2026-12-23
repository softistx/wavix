//! The listening connection to a room: a MoQ client that only subscribes. It
//! follows the listed users' `audio` tracks, or every user's as it appears.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use moq_net::announce::Kind as AnnounceKind;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

use super::request::{Listen, TranscribeRequest, is_user};
use crate::link::{LinkOptions, RelayConnector, admitted, client, read_user};
use crate::session::Inbound;

/// What one speaker's broadcast delivered.
#[derive(Debug)]
pub struct SpeakerInbound {
    /// The broadcast name, `u-<id>`.
    pub speaker: Arc<str>,
    pub event: Inbound,
}

/// The session's view of the room.
pub struct TranscribeLink {
    pub inbound: mpsc::Receiver<SpeakerInbound>,
    /// Dropped with the link: stops the connection.
    pub guard: Box<dyn Send>,
}

/// Opens the listening link. A port, so the specs need no relay.
pub trait TranscribeConnector: Send + Sync + 'static {
    fn connect(
        &self,
        request: TranscribeRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<TranscribeLink>> + Send>>;
}

/// A screen share is not someone speaking.
fn is_speaker(name: &str) -> bool {
    is_user(name) && !name.ends_with("-screen")
}

/// Reads one user's broadcast and tags what it delivers with the name.
async fn follow(
    consumer: moq_net::origin::Consumer,
    user: String,
    out: mpsc::Sender<SpeakerInbound>,
) {
    let (tx, mut rx) = mpsc::channel(64);
    let speaker: Arc<str> = user.as_str().into();
    let tag = async {
        while let Some(event) = rx.recv().await {
            let tagged = SpeakerInbound {
                speaker: speaker.clone(),
                event,
            };
            if out.send(tagged).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = read_user(consumer, user, tx) => {}
        () = tag => {}
    }
}

struct Reader(JoinHandle<()>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Follows every user announced in the room, until it is retracted.
async fn follow_all(consumer: moq_net::origin::Consumer, out: mpsc::Sender<SpeakerInbound>) {
    let mut announced = consumer.announced();
    // Dropping the map aborts every reader with this task.
    let mut users: HashMap<String, Reader> = HashMap::new();
    while let Some(update) = announced.next().await {
        let name = update.prefix.as_str().to_string();
        if !is_speaker(&name) {
            continue;
        }
        match update.kind {
            AnnounceKind::Announced | AnnounceKind::Updated => {
                users.entry(name.clone()).or_insert_with(|| {
                    Reader(tokio::spawn(follow(consumer.clone(), name, out.clone())))
                });
            }
            AnnounceKind::Retracted => {
                let Some(mut reader) = users.remove(&name) else {
                    continue;
                };
                // Waited for, so no event of this user follows `UserLeft`.
                reader.0.abort();
                let _ = (&mut reader.0).await;
                let left = SpeakerInbound {
                    speaker: name.into(),
                    event: Inbound::UserLeft,
                };
                if out.send(left).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Delivers what `listen` names until the connection closes. `out` drops
/// then, which is how the session learns of it.
pub(crate) async fn follow_listen(
    consumer: moq_net::origin::Consumer,
    listen: Listen,
    out: mpsc::Sender<SpeakerInbound>,
    connection: moq_tokio::Connection,
) {
    let read = async {
        match listen {
            Listen::All => follow_all(consumer, out).await,
            Listen::Users(users) => {
                let mut readers = JoinSet::new();
                for user in users {
                    readers.spawn(follow(consumer.clone(), user, out.clone()));
                }
                while readers.join_next().await.is_some() {}
            }
        }
    };
    tokio::select! {
        () = read => {}
        _ = connection.closed() => {}
    }
}

/// Stops the connection's tasks when the session drops its link.
struct Guard {
    tasks: Vec<JoinHandle<()>>,
    _connection: moq_tokio::Connection,
}

impl Drop for Guard {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Joins the room named by `request` without publishing anything.
pub async fn connect(
    request: &TranscribeRequest,
    options: LinkOptions,
) -> anyhow::Result<TranscribeLink> {
    let mut url = request.relay.clone();
    if !options.anonymous {
        url.query_pairs_mut().append_pair("jwt", &request.token);
    }
    let subscribe = moq_tokio::origin::spawn();
    let consumer = subscribe.consume();
    let connection = tokio::time::timeout(
        options.connect_timeout,
        client(options)?
            .with_subscriber(subscribe)
            .with_reconnect(false)
            .connect(url)
            .established(),
    )
    .await
    .map_err(|_| anyhow::anyhow!("relay connect timeout"))?
    .map_err(|e| anyhow::anyhow!("relay connect: {e}"))?;
    admitted(&connection).await?;

    let (out, inbound) = mpsc::channel(256);
    let listen = request.listen.clone();
    let closed = connection.clone();
    let reader = tokio::spawn(follow_listen(consumer, listen, out, closed));

    Ok(TranscribeLink {
        inbound,
        guard: Box::new(Guard {
            tasks: vec![reader],
            _connection: connection,
        }),
    })
}

impl TranscribeConnector for RelayConnector {
    fn connect(
        &self,
        request: TranscribeRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<TranscribeLink>> + Send>> {
        let options = self.0;
        Box::pin(async move { connect(&request, options).await })
    }
}

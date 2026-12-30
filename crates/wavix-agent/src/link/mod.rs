//! The agent's connection to a room: a MoQ client that subscribes to the
//! `audio` track of the users it listens to and publishes the agent's `catalog` and `events`.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use wavix_proto::Event;

use crate::request::{Ear, StartRequest};
use crate::session::{Inbound, Link};
use crate::transcribe::SpeakerInbound;
use crate::transcribe::link::follow_listen;
use crate::turn::AudioOut;

mod writers;

/// The agent's broadcast name inside the room.
pub const AGENT_BROADCAST: &str = "agent";
/// The room, as a session that tells speakers apart sees it. The channel
/// closing means the relay connection is gone.
pub struct RoomLink {
    pub inbound: mpsc::Receiver<SpeakerInbound>,
    pub events: mpsc::Sender<Event>,
    pub audio: Option<mpsc::Sender<AudioOut>>,
    /// Keeps the connection's tasks alive for as long as the link.
    pub guard: Box<dyn Send>,
}

/// What the agent's `catalog` track says: the reply audio and the events.
pub const CATALOG: &str =
    r#"{"audio":{"codec":"opus","sampleRate":48000,"channels":1},"events":{"format":"json"}}"#;

/// How long a fresh connection must stay open to count as admitted.
const ADMISSION_GRACE: Duration = Duration::from_millis(300);
/// The default wait for the relay. Shutdown starts at the signal (`main.rs`),
/// so a start still dialling does not delay stopping the live sessions.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// The relay learns of the user's broadcast a moment after the user connects,
/// so the agent asks again at this pace until it is routable.
const RETRY_EVERY: Duration = Duration::from_millis(250);

/// How the agent dials the relay.
#[derive(Clone, Copy, Debug)]
pub struct LinkOptions {
    /// Skips certificate verification. Development against a self-signed
    /// relay only; the binary refuses it unless asked by a flag.
    pub insecure_tls: bool,
    /// Present no token, for a `wavix-relay --dev` that is anonymous and
    /// refuses a token it cannot verify.
    pub anonymous: bool,
    /// How long to wait for the relay before the start fails
    /// (`relay-unreachable`).
    pub connect_timeout: Duration,
}

impl Default for LinkOptions {
    fn default() -> Self {
        Self {
            insecure_tls: false,
            anonymous: false,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }
}

pub(crate) fn client(options: LinkOptions) -> anyhow::Result<moq_tokio::Client> {
    let mut config = moq_tokio::connect::Config::default();
    if options.insecure_tls {
        config.tls.insecure = Some(true);
    }
    // One connection per session: the session ends when it drops.
    config.once = Some(true);
    config
        .init(Default::default())
        .map_err(|e| anyhow::anyhow!("moq client: {e}"))
}

/// The agent in the room, publishing, before it subscribes to anyone.
struct Joined {
    events: mpsc::Sender<Event>,
    audio: mpsc::Sender<AudioOut>,
    consumer: moq_net::origin::Consumer,
    connection: moq_tokio::Connection,
    writers: Vec<JoinHandle<()>>,
}

impl Joined {
    fn guard(mut self, reader: JoinHandle<()>) -> Box<dyn Send> {
        self.writers.push(reader);
        Box::new(Guard {
            tasks: self.writers,
            _connection: self.connection,
        })
    }
}

/// Joins the room named by `request` as the agent, listening to its one user.
pub async fn connect(request: &StartRequest, options: LinkOptions) -> anyhow::Result<Link> {
    let Ear::User(user) = request.ear.clone() else {
        anyhow::bail!("a session that listens to a room needs connect_room");
    };
    let joined = join(request, options).await?;
    let (inbound_tx, inbound) = mpsc::channel(256);
    let reader: JoinHandle<()> = tokio::spawn({
        let consumer = joined.consumer.clone();
        let connection = joined.connection.clone();
        async move {
            let read = read_user(consumer, user, inbound_tx);
            tokio::select! {
                () = read => {}
                _ = connection.closed() => {}
            }
        }
    });
    Ok(Link {
        inbound,
        events: joined.events.clone(),
        audio: Some(joined.audio.clone()),
        guard: joined.guard(reader),
    })
}

/// Joins the room as the agent, listening to whoever `request` names.
pub async fn connect_room(
    request: &StartRequest,
    options: LinkOptions,
) -> anyhow::Result<RoomLink> {
    let joined = join(request, options).await?;
    let (out, inbound) = mpsc::channel(256);
    let reader = tokio::spawn(follow_listen(
        joined.consumer.clone(),
        request.listen(),
        out,
        joined.connection.clone(),
    ));
    Ok(RoomLink {
        inbound,
        events: joined.events.clone(),
        audio: Some(joined.audio.clone()),
        guard: joined.guard(reader),
    })
}

async fn join(request: &StartRequest, options: LinkOptions) -> anyhow::Result<Joined> {
    let mut url = request.relay.clone();
    if !options.anonymous {
        url.query_pairs_mut().append_pair("jwt", &request.token);
    }

    let publish = moq_tokio::origin::spawn();
    let broadcast = publish.create_broadcast(AGENT_BROADCAST)?;
    let catalog = broadcast.create_track("catalog", None)?;
    let events = broadcast.create_track("events", None)?;
    let audio = broadcast.create_track("audio", None)?;
    broadcast.announce(Default::default())?;
    let subscribe = moq_tokio::origin::spawn();
    let consumer = subscribe.consume();

    let connection = tokio::time::timeout(
        options.connect_timeout,
        client(options)?
            .with_publisher(publish.consume())
            .with_subscriber(subscribe)
            .with_reconnect(false)
            .connect(url)
            .established(),
    )
    .await
    .map_err(|_| anyhow::anyhow!("relay connect timeout"))?
    .map_err(|e| anyhow::anyhow!("relay connect: {e}"))?;

    admitted(&connection).await?;

    let mut group = catalog.append_group()?;
    group.write_frame(moq_net::Timestamp::ZERO, CATALOG.as_bytes())?;
    group.finish()?;

    let (events_tx, events_rx) = mpsc::channel::<Event>(64);

    let (audio_tx, audio_rx) = mpsc::channel::<AudioOut>(256);
    let audio_writer = writers::spawn_audio(audio, audio_rx);

    let writer = writers::spawn_events(events, (broadcast, catalog, publish), events_rx);

    Ok(Joined {
        events: events_tx,
        audio: audio_tx,
        consumer,
        connection,
        writers: vec![writer, audio_writer],
    })
}

/// The relay admits the transport first and judges the token after: a
/// refusal shows as a close within a moment, which the caller should see
/// as a failed start rather than a session that ends by itself.
pub(crate) async fn admitted(connection: &moq_tokio::Connection) -> anyhow::Result<()> {
    if tokio::time::timeout(ADMISSION_GRACE, connection.closed())
        .await
        .is_ok()
    {
        anyhow::bail!("the relay closed the connection (token refused?)");
    }
    Ok(())
}

/// Follows the user's broadcast: joined while its `audio` track delivers,
/// left when it stops, then waits for it to come back.
pub(crate) async fn read_user(
    consumer: moq_net::origin::Consumer,
    user: String,
    inbound: mpsc::Sender<Inbound>,
) {
    loop {
        let Ok(broadcast) = consumer.request_broadcast(&user).await else {
            tokio::time::sleep(RETRY_EVERY).await;
            continue;
        };
        let Ok(track) = broadcast.track("audio") else {
            tokio::time::sleep(RETRY_EVERY).await;
            continue;
        };
        let Ok(mut track) = track.subscribe(None).await else {
            tokio::time::sleep(RETRY_EVERY).await;
            continue;
        };
        if inbound.send(Inbound::UserJoined).await.is_err() {
            return;
        }
        while let Ok(Some(mut group)) = track.recv_group().await {
            while let Ok(Some(frame)) = group.read_frame().await {
                if inbound.send(Inbound::Frame(frame.payload)).await.is_err() {
                    return;
                }
            }
        }
        if inbound.send(Inbound::UserLeft).await.is_err() {
            return;
        }
        tokio::time::sleep(RETRY_EVERY).await;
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

/// The production connector: dials the relay named by the request.
pub struct RelayConnector(pub LinkOptions);

impl crate::manager::Connector for RelayConnector {
    fn connect(
        &self,
        request: StartRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<Link>> + Send>> {
        let options = self.0;
        Box::pin(async move { connect(&request, options).await })
    }

    fn connect_room(
        &self,
        request: StartRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<RoomLink>> + Send>> {
        let options = self.0;
        Box::pin(async move { connect_room(&request, options).await })
    }
}

//! Headless load test for a Wavix relay: one publisher sends synthetic video
//! and audio, N subscribers (each its own QUIC session) receive them, and the
//! report says what was delivered. The relay's own CPU and memory are sampled
//! by `scripts/loadtest-room.ts`, which starts both programs.
//!
//! ```text
//! wavix-loadtest --relay https://127.0.0.1:4443 --subscribers 50 --seconds 30
//! ```
//!
//! It dials a `wavix-relay --dev` (anonymous, self-signed), so it skips
//! certificate checks. The media is synthetic: the frames carry the real
//! headers and sizes of the 1.2 Mbit/s, 24 fps, 2 s GOP picture a camera
//! publishes, and a send time so the receivers measure the delay.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use bytes::Bytes;
use wavix_proto::{HEADER_LEN, ObjectHeader, VIDEO_HEADER_LEN, VideoHeader};

const BROADCAST: &str = "pub";
/// A key frame is this many times a delta frame.
const KEY_RATIO: usize = 8;
/// One audio object a 20 ms frame: header plus about 60 bytes of Opus.
const AUDIO_PAYLOAD: usize = 60;

struct Args {
    relay: url::Url,
    subscribers: usize,
    seconds: u64,
    kbps: u64,
    fps: u64,
    gop_secs: u64,
    ramp_ms: u64,
}

fn parse() -> anyhow::Result<Args> {
    let mut args = Args {
        relay: "https://127.0.0.1:4443".parse()?,
        subscribers: 50,
        seconds: 30,
        kbps: 1200,
        fps: 24,
        gop_secs: 2,
        ramp_ms: 20,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--relay" => args.relay = value()?.parse()?,
            "--subscribers" => args.subscribers = value()?.parse()?,
            "--seconds" => args.seconds = value()?.parse()?,
            "--kbps" => args.kbps = value()?.parse()?,
            "--fps" => args.fps = value()?.parse()?,
            "--gop-secs" => args.gop_secs = value()?.parse()?,
            "--ramp-ms" => args.ramp_ms = value()?.parse()?,
            other => bail!(
                "unknown flag {other}; flags: --relay --subscribers --seconds --kbps --fps --gop-secs --ramp-ms"
            ),
        }
    }
    if args.fps == 0 || args.gop_secs == 0 || args.seconds == 0 {
        bail!("--fps, --gop-secs and --seconds must be above 0");
    }
    Ok(args)
}

fn client() -> anyhow::Result<moq_tokio::Client> {
    let mut config = moq_tokio::connect::Config::default();
    config.tls.insecure = Some(true);
    config.once = Some(true);
    config
        .init(Default::default())
        .map_err(|e| anyhow::anyhow!("moq client: {e}"))
}

fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

/// What one subscriber received while the window was open.
#[derive(Default)]
struct Counters {
    video_frames: AtomicU64,
    video_bytes: AtomicU64,
    audio_frames: AtomicU64,
    audio_bytes: AtomicU64,
    /// Set once the first video frame arrived.
    receiving: AtomicBool,
    /// Delay of each video frame, in ms, while the window was open.
    latencies: Mutex<Vec<u32>>,
}

async fn publisher(
    relay: url::Url,
    kbps: u64,
    fps: u64,
    gop_secs: u64,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let publish = moq_tokio::origin::spawn();
    let broadcast = publish.create_broadcast(BROADCAST)?;
    let catalog = broadcast.create_track("catalog", None)?;
    let video = broadcast.create_track("video", None)?;
    let audio = broadcast.create_track("audio", None)?;
    broadcast.announce(Default::default())?;
    let connection = client()?
        .with_publisher(publish.consume())
        .with_reconnect(false)
        .connect(relay)
        .established()
        .await
        .map_err(|e| anyhow::anyhow!("publisher connect: {e}"))?;

    let mut group = catalog.append_group()?;
    let entry = format!(
        r#"{{"audio":{{"codec":"opus","sampleRate":48000,"channels":1}},"video":{{"codec":"vp8","width":1280,"height":720,"fps":{fps}}}}}"#
    );
    group.write_frame(moq_net::Timestamp::ZERO, entry.as_bytes())?;
    group.finish()?;

    // Bytes per GOP = kbps * 125 * gop_secs; one key frame and the rest deltas.
    let gop_frames = (fps * gop_secs) as usize;
    let gop_bytes = (kbps * 125 * gop_secs) as usize;
    let delta = (gop_bytes / (gop_frames - 1 + KEY_RATIO)).max(64);
    let key = delta * KEY_RATIO;

    let frame_every = Duration::from_micros(1_000_000 / fps);
    let mut video_tick = tokio::time::interval(frame_every);
    let mut audio_tick = tokio::time::interval(Duration::from_millis(20));
    video_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    audio_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut seq = 0u32;
    let mut aseq = 0u32;
    let mut open: Option<moq_net::group::Producer> = None;
    let mut agroup: Option<moq_net::group::Producer> = None;
    let started = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        tokio::select! {
            _ = video_tick.tick() => {
                let is_key = (seq as usize).is_multiple_of(gop_frames);
                if is_key {
                    if let Some(done) = open.take() { let _ = done.finish(); }
                    open = Some(video.append_group()?);
                }
                let header = VideoHeader {
                    sequence: seq,
                    timestamp: (started.elapsed().as_micros() * 90 / 1000) as u32,
                    key: is_key,
                };
                let size = if is_key { key } else { delta };
                let mut body = vec![0u8; VIDEO_HEADER_LEN + size];
                body[..VIDEO_HEADER_LEN].copy_from_slice(&header.encode());
                // The send time, then filler.
                body[VIDEO_HEADER_LEN..VIDEO_HEADER_LEN + 8]
                    .copy_from_slice(&now_micros().to_be_bytes());
                if let Some(group) = open.as_mut() {
                    group.write_frame(moq_net::Timestamp::ZERO, Bytes::from(body))?;
                }
                seq = seq.wrapping_add(1);
            }
            _ = audio_tick.tick() => {
                // One group per second of speech keeps late joiners close to live.
                if aseq.is_multiple_of(50) {
                    if let Some(done) = agroup.take() { let _ = done.finish(); }
                    agroup = Some(audio.append_group()?);
                }
                let header = ObjectHeader { sequence: aseq, timestamp: aseq.wrapping_mul(960) };
                let mut body = vec![0u8; HEADER_LEN + AUDIO_PAYLOAD];
                body[..HEADER_LEN].copy_from_slice(&header.encode());
                if let Some(group) = agroup.as_mut() {
                    group.write_frame(moq_net::Timestamp::ZERO, Bytes::from(body))?;
                }
                aseq = aseq.wrapping_add(1);
            }
        }
    }
    drop(connection);
    Ok(())
}

async fn subscriber(
    relay: url::Url,
    counters: Arc<Counters>,
    measuring: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let subscribe = moq_tokio::origin::spawn();
    let consumer = subscribe.consume();
    let _connection = client()?
        .with_subscriber(subscribe)
        .with_reconnect(false)
        .connect(relay)
        .established()
        .await
        .map_err(|e| anyhow::anyhow!("subscriber connect: {e}"))?;
    // The relay learns of the publisher's broadcast a moment after it
    // connects, so ask again until it is routable.
    let mut tries = 0;
    let broadcast = loop {
        match consumer.request_broadcast(BROADCAST).await {
            Ok(found) => break found,
            Err(error) if tries >= 40 => bail!("broadcast: {error}"),
            Err(_) => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    };

    let audio_counters = counters.clone();
    let audio_track = broadcast.track("audio")?;
    let audio_measuring = measuring.clone();
    let audio = tokio::spawn(async move {
        let Ok(mut track) = audio_track.subscribe(None).await else {
            return;
        };
        while let Ok(Some(mut group)) = track.recv_group().await {
            while let Ok(Some(frame)) = group.read_frame().await {
                if audio_measuring.load(Ordering::Relaxed) {
                    audio_counters.audio_frames.fetch_add(1, Ordering::Relaxed);
                    audio_counters
                        .audio_bytes
                        .fetch_add(frame.payload.len() as u64, Ordering::Relaxed);
                }
            }
        }
    });

    let mut track = broadcast.track("video")?.subscribe(None).await?;
    while let Ok(Some(mut group)) = track.recv_group().await {
        while let Ok(Some(frame)) = group.read_frame().await {
            counters.receiving.store(true, Ordering::Relaxed);
            if !measuring.load(Ordering::Relaxed) {
                continue;
            }
            counters.video_frames.fetch_add(1, Ordering::Relaxed);
            counters
                .video_bytes
                .fetch_add(frame.payload.len() as u64, Ordering::Relaxed);
            let at = VIDEO_HEADER_LEN;
            if frame.payload.len() >= at + 8 {
                let sent = u64::from_be_bytes(frame.payload[at..at + 8].try_into()?);
                let ms = now_micros().saturating_sub(sent).div_ceil(1000) as u32;
                if let Ok(mut all) = counters.latencies.lock() {
                    all.push(ms);
                }
            }
        }
    }
    audio.abort();
    Ok(())
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i]
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = parse()?;
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("a crypto provider is already installed"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let publisher_task = tokio::spawn({
        let run = publisher(
            args.relay.clone(),
            args.kbps,
            args.fps,
            args.gop_secs,
            stop.clone(),
        );
        async move {
            if let Err(error) = run.await {
                eprintln!("publisher ended: {error:#}");
            }
        }
    });
    // The broadcast must be announced before the first subscriber asks.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let measuring = Arc::new(AtomicBool::new(false));
    let mut all = Vec::new();
    let mut tasks = Vec::new();
    for _ in 0..args.subscribers {
        let counters = Arc::new(Counters::default());
        all.push(counters.clone());
        let run = subscriber(args.relay.clone(), counters, measuring.clone());
        tasks.push(tokio::spawn(async move {
            if let Err(error) = run.await {
                eprintln!("subscriber ended: {error:#}");
            }
        }));
        tokio::time::sleep(Duration::from_millis(args.ramp_ms)).await;
    }

    // Wait for every subscriber to get its first frame (at most 30 s), then settle.
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && all.iter().any(|c| !c.receiving.load(Ordering::Relaxed)) {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let receiving_at_start = all
        .iter()
        .filter(|c| c.receiving.load(Ordering::Relaxed))
        .count();
    eprintln!(
        "{receiving_at_start}/{} subscribers receiving; measuring {} s",
        args.subscribers, args.seconds
    );
    tokio::time::sleep(Duration::from_secs(3)).await;

    println!("MEASURE_START");
    measuring.store(true, Ordering::Relaxed);
    let started = Instant::now();
    tokio::time::sleep(Duration::from_secs(args.seconds)).await;
    measuring.store(false, Ordering::Relaxed);
    let elapsed = started.elapsed().as_secs_f64();
    println!("MEASURE_END");

    let mut fps: Vec<f64> = all
        .iter()
        .map(|c| c.video_frames.load(Ordering::Relaxed) as f64 / elapsed)
        .collect();
    fps.sort_by(|a, b| a.total_cmp(b));
    let video_bytes: u64 = all
        .iter()
        .map(|c| c.video_bytes.load(Ordering::Relaxed))
        .sum();
    let audio_bytes: u64 = all
        .iter()
        .map(|c| c.audio_bytes.load(Ordering::Relaxed))
        .sum();
    let audio_frames: u64 = all
        .iter()
        .map(|c| c.audio_frames.load(Ordering::Relaxed))
        .sum();
    let total_bytes = video_bytes + audio_bytes;
    let mut lat: Vec<f64> = all
        .iter()
        .filter_map(|c| c.latencies.lock().ok().map(|l| l.clone()))
        .flatten()
        .map(f64::from)
        .collect();
    lat.sort_by(|a, b| a.total_cmp(b));
    let still_receiving = all
        .iter()
        .filter(|c| c.receiving.load(Ordering::Relaxed))
        .count();
    let n = args.subscribers.max(1) as f64;
    let report = serde_json::json!({
        "subscribers": args.subscribers,
        "receiving": still_receiving,
        "seconds": elapsed,
        "expectedFps": args.fps,
        "videoFps": {
            "min": percentile(&fps, 0.0),
            "p5": percentile(&fps, 0.05),
            "median": percentile(&fps, 0.5),
        },
        "audioFramesPerSecondPerSubscriber": audio_frames as f64 / elapsed / n,
        "videoDeliveredRatio": percentile(&fps, 0.5) / args.fps as f64,
        "payloadMbitPerSecondTotal": total_bytes as f64 * 8.0 / elapsed / 1e6,
        "payloadKbitPerSecondPerSubscriber": total_bytes as f64 * 8.0 / elapsed / 1e3 / n,
        "latencyMs": {
            "samples": lat.len(),
            "p50": percentile(&lat, 0.5),
            "p95": percentile(&lat, 0.95),
            "p99": percentile(&lat, 0.99),
        },
    });
    println!("REPORT {report}");

    stop.store(true, Ordering::Relaxed);
    let _ = publisher_task.await;
    for task in tasks {
        task.abort();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::percentile;

    #[test]
    fn percentile_of_nothing_is_zero() {
        assert_eq!(percentile(&[], 0.5), 0.0);
    }

    #[test]
    fn percentile_picks_the_nearest_rank() {
        let sorted: Vec<f64> = (0..=100).map(f64::from).collect();
        assert_eq!(percentile(&sorted, 0.0), 0.0);
        assert_eq!(percentile(&sorted, 0.5), 50.0);
        assert_eq!(percentile(&sorted, 0.95), 95.0);
        assert_eq!(percentile(&sorted, 1.0), 100.0);
    }
}

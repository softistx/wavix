//! One piece in the natural voice, played as it arrives.

use super::Piece;
use super::speak::{Output, Over};
use crate::bargein::audio_ms;
use crate::tts::{Failure, Natural, Off};

/// A first guess of how long a character takes to say, so that a barge-in
/// while the audio is still arriving does not count the whole text as heard.
const MS_PER_CHARACTER: u32 = 65;

/// What came of a piece.
pub(super) enum Said {
    /// Some of it was played: it is not said again.
    Done,
    /// None of it: the local voice says it.
    Nothing,
}

/// Publishes the `voice` event when the count or the state moved.
async fn tell(output: &Output, natural: &Natural) -> Result<(), Over> {
    match natural.news() {
        Some(event) => output.events.send(event).await.map_err(|_| Over),
        None => Ok(()),
    }
}

/// Asks the natural voice for `piece`, unless the session stopped using it.
pub(super) async fn say(
    output: &mut Output,
    natural: &Natural,
    piece: &Piece,
) -> Result<Said, Over> {
    tell(output, natural).await?;
    let Some(voice) = natural.voice() else {
        return Ok(Said::Nothing);
    };
    let Some(mut stream) = voice.stream(&piece.text) else {
        return Ok(Said::Nothing);
    };
    natural.count(&piece.text);
    let rate = voice.sample_rate();
    let estimate = u32::try_from(piece.text.chars().count())
        .unwrap_or(u32::MAX)
        .saturating_mul(MS_PER_CHARACTER);
    let mut said = Said::Nothing;
    tell(output, natural).await?;
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(samples) => {
                if matches!(said, Said::Nothing) {
                    output.progress.begin(&piece.text, estimate);
                    said = Said::Done;
                }
                output.progress.grow(audio_ms(samples.len(), rate));
                output.play(&samples, rate, piece).await?;
            }
            Err(failure) => {
                note(output, natural, piece, failure);
                tell(output, natural).await?;
                return Ok(said);
            }
        }
    }
    if matches!(said, Said::Done) {
        output.progress.complete();
    }
    Ok(said)
}

fn note(output: &Output, natural: &Natural, piece: &Piece, failure: Failure) {
    eprintln!(
        "wavix-agent: the natural voice failed on turn {}: {failure}",
        output.turn
    );
    output.metrics.natural_failure(failure.lasting);
    if !failure.sent {
        natural.uncount(&piece.text);
    }
    if failure.lasting {
        natural.turn_off(Off::Refused);
    }
}

#[cfg(test)]
mod tests;

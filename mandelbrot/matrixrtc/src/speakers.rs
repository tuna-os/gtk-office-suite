// SPDX-License-Identifier: GPL-3.0-or-later

//! Who speaks in a call.

/// The identities of those who speak, loudest first, given the identity,
/// whether they speak and the audio level of every remote participant.
///
/// This must be given everyone: `LiveKit`'s `ActiveSpeakersChanged` event only
/// lists the speakers that changed, so it is not the list of who speaks.
pub fn loudest_speakers(
    participants: impl IntoIterator<Item = (String, bool, f32)>,
) -> Vec<String> {
    let mut speakers = participants
        .into_iter()
        .filter(|(_, speaking, _)| *speaking)
        .collect::<Vec<_>>();
    speakers.sort_by(|(a, _, a_level), (b, _, b_level)| {
        b_level.total_cmp(a_level).then_with(|| a.cmp(b))
    });
    speakers
        .into_iter()
        .map(|(identity, ..)| identity)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speakers(participants: &[(&str, bool, f32)]) -> Vec<String> {
        loudest_speakers(
            participants
                .iter()
                .map(|&(identity, speaking, level)| (identity.to_owned(), speaking, level)),
        )
    }

    /// Bob stops while Alice's level is unchanged, so that the event of
    /// `LiveKit` lists nobody. Alice still speaks.
    #[test]
    fn one_of_two_speakers_stopping_keeps_the_other() {
        assert_eq!(
            speakers(&[("alice", true, 0.8), ("bob", false, 0.0)]),
            ["alice"]
        );
    }

    /// Bob starts quietly while Alice's level is unchanged, so that the event
    /// of `LiveKit` only lists Bob. Alice is still the loudest.
    #[test]
    fn a_quieter_speaker_does_not_replace_a_louder_one() {
        assert_eq!(
            speakers(&[
                ("bob", true, 0.2),
                ("alice", true, 0.8),
                ("carol", false, 0.9)
            ]),
            ["alice", "bob"]
        );
    }

    #[test]
    fn equal_levels_have_a_stable_order() {
        assert_eq!(
            speakers(&[("bob", true, 0.5), ("alice", true, 0.5)]),
            ["alice", "bob"]
        );
    }
}

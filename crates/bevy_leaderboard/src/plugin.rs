use alloc::vec::Vec;

use bevy_app::{App, Plugin, Update};
use bevy_ecs::message::{Message, MessageReader, MessageWriter};
use bevy_ecs::prelude::{Res, ResMut};
use bevy_ecs::schedule::IntoScheduleConfigs;
use bevy_time::{Time, Virtual};

use crate::{
    leaderboard::Leaderboard,
    season::{CompetitorId, SeasonId, SeasonSchedule, SubmissionTime},
};

/// A score submitted through Bevy's message system.
#[derive(Clone, Copy, Debug, Message, PartialEq, Eq)]
pub struct ScoreSubmitted {
    /// The competitor submitting the score.
    pub competitor: CompetitorId,
    /// The submitted score. Negative scores are valid.
    pub score: i64,
    /// The exact submission time used for season lookup and tie-breaking.
    pub submitted_at: SubmissionTime,
}

/// Emitted when the leaderboard advances to a new season.
#[derive(Clone, Copy, Debug, Message, PartialEq, Eq)]
pub struct SeasonChanged {
    /// The previous active season, if any.
    pub previous: Option<SeasonId>,
    /// The newly active season.
    pub current: SeasonId,
    /// The clock value at which the reset was observed.
    pub at: SubmissionTime,
}

/// Installs a [`Leaderboard`] resource and its score/season systems.
///
/// The plugin listens to [`ScoreSubmitted`] messages and advances the leaderboard using
/// [`Time<Virtual>`]. A score message therefore supplies the authoritative submission timestamp;
/// the virtual clock only controls when season resets are observed.
#[derive(Clone, Debug)]
pub struct LeaderboardPlugin {
    /// The season layout assigned to the leaderboard.
    pub schedule: SeasonSchedule,
}

impl LeaderboardPlugin {
    /// Creates a plugin with the given season schedule.
    pub const fn new(schedule: SeasonSchedule) -> Self {
        Self { schedule }
    }
}

impl Default for LeaderboardPlugin {
    fn default() -> Self {
        Self::new(SeasonSchedule::default())
    }
}

impl Plugin for LeaderboardPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Leaderboard::new(self.schedule.clone()))
            .add_message::<ScoreSubmitted>()
            .add_message::<SeasonChanged>()
            .add_systems(Update, (advance_season, record_scores).chain());
    }
}

fn advance_season(
    time: Option<Res<Time<Virtual>>>,
    mut leaderboard: ResMut<Leaderboard>,
    mut changes: MessageWriter<SeasonChanged>,
) {
    let Some(time) = time else {
        return;
    };

    if let Some(change) = leaderboard.advance_to(SubmissionTime::from_duration(time.elapsed())) {
        changes.write(SeasonChanged {
            previous: change.previous,
            current: change.current,
            at: change.at,
        });
    }
}

fn record_scores(
    mut submissions: MessageReader<ScoreSubmitted>,
    mut leaderboard: ResMut<Leaderboard>,
) {
    let batch: Vec<_> = submissions
        .read()
        .map(|submission| {
            (
                submission.competitor,
                submission.score,
                submission.submitted_at,
            )
        })
        .collect();

    if !batch.is_empty() {
        let _ = leaderboard.submit_many(batch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::season::SeasonStart;

    #[test]
    fn plugin_installs_leaderboard_and_applies_messages() {
        let schedule = SeasonSchedule::new([
            SeasonStart::new(SeasonId(1), SubmissionTime(0)),
            SeasonStart::new(SeasonId(2), SubmissionTime(100)),
        ])
        .unwrap();
        let mut app = App::new();
        app.add_plugins(LeaderboardPlugin::new(schedule));
        app.world_mut().write_message(ScoreSubmitted {
            competitor: CompetitorId(7),
            score: -3,
            submitted_at: SubmissionTime(100),
        });
        app.update();

        let leaderboard = app.world().resource::<Leaderboard>();
        assert_eq!(leaderboard.rank_of(SeasonId(2), CompetitorId(7)), Some(1));
        assert_eq!(
            leaderboard
                .score(SeasonId(2), CompetitorId(7))
                .unwrap()
                .score,
            -3
        );
    }
}

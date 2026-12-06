use alloc::collections::BTreeMap;
use core::fmt;

use bevy_ecs::prelude::Resource;

use crate::{
    index::{Rank, SeasonScoreTimeRankIndex},
    season::{
        CompetitorId, SeasonId, SeasonSchedule, SeasonScheduleError, SeasonStart, SubmissionTime,
    },
};

/// A canonical score record before rank assignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScoreRecord {
    /// The season containing the submission.
    pub season: SeasonId,
    /// The competitor who submitted the score.
    pub competitor: CompetitorId,
    /// The score. Negative scores are valid.
    pub score: i64,
    /// The exact submission time, used before competitor ID to break score ties.
    pub submitted_at: SubmissionTime,
}

/// The result of recording one score.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmissionOutcome {
    /// A new `(season, competitor)` record was inserted.
    Inserted {
        /// The record's season.
        season: SeasonId,
        /// The new rank.
        rank: Rank,
    },
    /// An existing record was replaced.
    Updated {
        /// The record's season.
        season: SeasonId,
        /// The score that was replaced.
        previous_score: i64,
        /// The new rank.
        rank: Rank,
    },
    /// The submission was older than the stored record and was ignored.
    Stale {
        /// The record's season.
        season: SeasonId,
        /// The rank that remains unchanged.
        rank: Rank,
    },
}

/// A season transition detected by [`Leaderboard::advance_to`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeasonChange {
    /// The season that was active before the transition.
    pub previous: Option<SeasonId>,
    /// The season that is active at the transition time.
    pub current: SeasonId,
    /// The time at which the transition was observed.
    pub at: SubmissionTime,
}

/// A deterministic, season-partitioned leaderboard.
///
/// Scores are keyed by `(season, competitor)`. A newer submission replaces the previous score
/// for that key in the same season, including when the score decreases. A submission with an
/// older timestamp is stale and leaves the existing record untouched.
///
/// Every mutation rebuilds the [`SeasonScoreTimeRankIndex`], so queries always observe
/// deterministic ranks. Use [`Self::submit_many`] when loading a large batch to pay for one reorder
/// instead of one per score.
#[derive(Clone, Debug, Resource)]
pub struct Leaderboard {
    schedule: SeasonSchedule,
    records: BTreeMap<(SeasonId, CompetitorId), ScoreRecord>,
    index: SeasonScoreTimeRankIndex,
    active_season: Option<SeasonId>,
    clock: SubmissionTime,
}

impl Leaderboard {
    /// Creates an empty leaderboard for `schedule`.
    pub fn new(schedule: SeasonSchedule) -> Self {
        let active_season = schedule.season_at(SubmissionTime(0));
        Self {
            schedule,
            records: BTreeMap::new(),
            index: SeasonScoreTimeRankIndex::default(),
            active_season,
            clock: SubmissionTime(0),
        }
    }

    /// Builds a leaderboard from season starts.
    pub fn from_season_starts(
        starts: impl IntoIterator<Item = SeasonStart>,
    ) -> Result<Self, SeasonScheduleError> {
        SeasonSchedule::new(starts).map(Self::new)
    }

    /// Returns the schedule used to partition submissions.
    pub fn schedule(&self) -> &SeasonSchedule {
        &self.schedule
    }

    /// Returns the canonical season/score/time/rank index.
    pub fn index(&self) -> &SeasonScoreTimeRankIndex {
        &self.index
    }

    /// Returns the season most recently reached through [`Self::advance_to`].
    pub fn active_season(&self) -> Option<SeasonId> {
        self.active_season
    }

    /// Returns the last time passed to [`Self::advance_to`].
    pub fn clock(&self) -> SubmissionTime {
        self.clock
    }

    /// Records a score in the season that contains `submitted_at`.
    ///
    /// The season lookup and the index rebuild both happen before this method returns. A
    /// timestamp exactly on a season boundary belongs to the new season.
    pub fn submit(
        &mut self,
        competitor: CompetitorId,
        score: i64,
        submitted_at: SubmissionTime,
    ) -> Result<SubmissionOutcome, LeaderboardError> {
        let outcome = self.apply_submission(competitor, score, submitted_at)?;
        self.rebuild_index();
        Ok(self.with_current_rank(outcome, competitor))
    }

    /// Records several scores and rebuilds the ranking index once.
    ///
    /// Stale and replaced records follow the same rules as [`Self::submit`]. The index is rebuilt
    /// even if an error is returned, so successfully applied records remain queryable.
    pub fn submit_many(
        &mut self,
        submissions: impl IntoIterator<Item = (CompetitorId, i64, SubmissionTime)>,
    ) -> Result<usize, LeaderboardError> {
        let mut applied = 0;
        let result = (|| {
            for (competitor, score, submitted_at) in submissions {
                match self.apply_submission(competitor, score, submitted_at)? {
                    SubmissionOutcome::Inserted { .. } | SubmissionOutcome::Updated { .. } => {
                        applied += 1;
                    }
                    SubmissionOutcome::Stale { .. } => {}
                }
            }
            Ok(applied)
        })();
        self.rebuild_index();
        result
    }

    /// Advances the season clock and reorders the index when a season boundary is crossed.
    ///
    /// A timestamp exactly at a season start selects the new season. Moving the clock backwards is
    /// ignored. The first observation of a season also rebuilds the index.
    pub fn advance_to(&mut self, time: SubmissionTime) -> Option<SeasonChange> {
        if time < self.clock {
            return None;
        }
        self.clock = time;

        let current = self.schedule.season_at(time)?;
        if self.active_season == Some(current) {
            return None;
        }

        let previous = self.active_season.replace(current);
        self.rebuild_index();
        Some(SeasonChange {
            previous,
            current,
            at: time,
        })
    }

    /// Rebuilds all ranks in canonical season/score/time/ID order.
    ///
    /// This is the reorder step used by season resets.
    pub fn rebuild_rankings(&mut self) {
        self.rebuild_index();
    }

    /// Returns the stored record for a competitor in a season.
    pub fn score(&self, season: SeasonId, competitor: CompetitorId) -> Option<&ScoreRecord> {
        self.records.get(&(season, competitor))
    }

    /// Returns a competitor's rank in a season.
    pub fn rank_of(&self, season: SeasonId, competitor: CompetitorId) -> Option<Rank> {
        self.index.rank_of(season, competitor)
    }

    /// Returns the ranked entries for a season.
    pub fn entries_for_season(&self, season: SeasonId) -> &[crate::RankedScore] {
        self.index.entries_for_season(season)
    }

    /// Returns the total number of canonical score records.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Returns `true` if no scores have been recorded.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    fn apply_submission(
        &mut self,
        competitor: CompetitorId,
        score: i64,
        submitted_at: SubmissionTime,
    ) -> Result<SubmissionOutcome, LeaderboardError> {
        let season = self
            .schedule
            .season_at(submitted_at)
            .ok_or(LeaderboardError::NoSeasonAtTime(submitted_at))?;
        let key = (season, competitor);
        let previous = self.records.get(&key).copied();

        if let Some(previous) = previous
            && submitted_at < previous.submitted_at
        {
            let rank = self.index.rank_of(season, competitor).unwrap_or(0);
            return Ok(SubmissionOutcome::Stale { season, rank });
        }

        self.records.insert(
            key,
            ScoreRecord {
                season,
                competitor,
                score,
                submitted_at,
            },
        );

        if let Some(previous) = previous {
            Ok(SubmissionOutcome::Updated {
                season,
                previous_score: previous.score,
                rank: 0,
            })
        } else {
            Ok(SubmissionOutcome::Inserted { season, rank: 0 })
        }
    }

    fn rebuild_index(&mut self) {
        self.index.rebuild(self.records.values().copied());
    }

    fn with_current_rank(
        &self,
        outcome: SubmissionOutcome,
        competitor: CompetitorId,
    ) -> SubmissionOutcome {
        match outcome {
            SubmissionOutcome::Inserted { season, .. } => SubmissionOutcome::Inserted {
                season,
                rank: self.index.rank_of(season, competitor).unwrap_or(0),
            },
            SubmissionOutcome::Updated {
                season,
                previous_score,
                ..
            } => SubmissionOutcome::Updated {
                season,
                previous_score,
                rank: self.index.rank_of(season, competitor).unwrap_or(0),
            },
            SubmissionOutcome::Stale { season, .. } => SubmissionOutcome::Stale {
                season,
                rank: self.index.rank_of(season, competitor).unwrap_or(0),
            },
        }
    }
}

impl Default for Leaderboard {
    fn default() -> Self {
        Self::new(SeasonSchedule::default())
    }
}

/// Errors returned by leaderboard mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaderboardError {
    /// No season covers the supplied timestamp.
    NoSeasonAtTime(SubmissionTime),
    /// The configured season schedule is invalid.
    InvalidSchedule(SeasonScheduleError),
}

impl From<SeasonScheduleError> for LeaderboardError {
    fn from(value: SeasonScheduleError) -> Self {
        Self::InvalidSchedule(value)
    }
}

impl fmt::Display for LeaderboardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSeasonAtTime(time) => {
                write!(formatter, "no season contains submission time {}", time.0)
            }
            Self::InvalidSchedule(error) => write!(formatter, "invalid season schedule: {error}"),
        }
    }
}

impl core::error::Error for LeaderboardError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::InvalidSchedule(error) => Some(error),
            Self::NoSeasonAtTime(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::season::SeasonStart;

    fn schedule() -> SeasonSchedule {
        SeasonSchedule::new([
            SeasonStart::new(SeasonId(1), SubmissionTime(0)),
            SeasonStart::new(SeasonId(2), SubmissionTime(100)),
        ])
        .unwrap()
    }

    fn rank(outcome: SubmissionOutcome) -> Rank {
        match outcome {
            SubmissionOutcome::Inserted { rank, .. }
            | SubmissionOutcome::Updated { rank, .. }
            | SubmissionOutcome::Stale { rank, .. } => rank,
        }
    }

    #[test]
    fn submit_returns_the_new_rank() {
        let mut leaderboard = Leaderboard::new(schedule());
        assert_eq!(
            rank(
                leaderboard
                    .submit(CompetitorId(1), 10, SubmissionTime(10))
                    .unwrap()
            ),
            1
        );
        let outcome = leaderboard
            .submit(CompetitorId(2), 20, SubmissionTime(20))
            .unwrap();
        assert_eq!(rank(outcome), 1);
    }

    #[test]
    fn score_rollback_replaces_the_old_score() {
        let mut leaderboard = Leaderboard::new(schedule());
        leaderboard
            .submit(CompetitorId(1), 100, SubmissionTime(10))
            .unwrap();
        leaderboard
            .submit(CompetitorId(2), 90, SubmissionTime(20))
            .unwrap();

        let outcome = leaderboard
            .submit(CompetitorId(2), 10, SubmissionTime(30))
            .unwrap();
        assert!(matches!(
            outcome,
            SubmissionOutcome::Updated {
                previous_score: 90,
                ..
            }
        ));
        assert_eq!(
            leaderboard
                .score(SeasonId(1), CompetitorId(2))
                .unwrap()
                .score,
            10
        );
        assert_eq!(leaderboard.rank_of(SeasonId(1), CompetitorId(2)), Some(2));
    }

    #[test]
    fn stale_submission_does_not_roll_back_a_newer_record() {
        let mut leaderboard = Leaderboard::new(schedule());
        leaderboard
            .submit(CompetitorId(1), 100, SubmissionTime(20))
            .unwrap();

        let outcome = leaderboard
            .submit(CompetitorId(1), 10, SubmissionTime(10))
            .unwrap();
        assert!(matches!(outcome, SubmissionOutcome::Stale { .. }));
        assert_eq!(
            leaderboard
                .score(SeasonId(1), CompetitorId(1))
                .unwrap()
                .score,
            100
        );
    }

    #[test]
    fn exact_boundary_submission_is_in_the_new_season_and_reset_reorders() {
        let mut leaderboard = Leaderboard::new(schedule());
        leaderboard
            .submit(CompetitorId(1), 100, SubmissionTime(10))
            .unwrap();
        leaderboard
            .submit(CompetitorId(2), 100, SubmissionTime(10))
            .unwrap();
        leaderboard
            .submit(CompetitorId(3), 100, SubmissionTime(20))
            .unwrap();
        assert_eq!(leaderboard.rank_of(SeasonId(1), CompetitorId(3)), Some(3));

        let submission = leaderboard
            .submit(CompetitorId(1), 50, SubmissionTime(100))
            .unwrap();
        assert!(matches!(
            submission,
            SubmissionOutcome::Inserted {
                season: SeasonId(2),
                ..
            }
        ));

        let change = leaderboard.advance_to(SubmissionTime(100)).unwrap();
        assert_eq!(change.previous, Some(SeasonId(1)));
        assert_eq!(change.current, SeasonId(2));
        assert_eq!(leaderboard.rank_of(SeasonId(2), CompetitorId(1)), Some(1));
        assert_eq!(
            leaderboard.rank_of(SeasonId(1), CompetitorId(1)),
            Some(1),
            "old season ranks must remain stable after reset"
        );
        assert_eq!(leaderboard.rank_of(SeasonId(1), CompetitorId(3)), Some(3));
    }

    #[test]
    fn negative_scores_rank_without_clamping() {
        let mut leaderboard = Leaderboard::new(schedule());
        leaderboard
            .submit(CompetitorId(1), -1, SubmissionTime(10))
            .unwrap();
        leaderboard
            .submit(CompetitorId(2), -10, SubmissionTime(20))
            .unwrap();
        leaderboard
            .submit(CompetitorId(3), 0, SubmissionTime(30))
            .unwrap();

        assert_eq!(leaderboard.rank_of(SeasonId(1), CompetitorId(3)), Some(1));
        assert_eq!(leaderboard.rank_of(SeasonId(1), CompetitorId(1)), Some(2));
        assert_eq!(leaderboard.rank_of(SeasonId(1), CompetitorId(2)), Some(3));
    }

    #[test]
    fn batch_submission_reorders_once() {
        let mut leaderboard = Leaderboard::new(schedule());
        let applied = leaderboard
            .submit_many([
                (CompetitorId(3), 10, SubmissionTime(30)),
                (CompetitorId(1), 10, SubmissionTime(10)),
                (CompetitorId(2), 10, SubmissionTime(20)),
            ])
            .unwrap();

        assert_eq!(applied, 3);
        assert_eq!(
            leaderboard
                .entries_for_season(SeasonId(1))
                .iter()
                .map(|entry| entry.competitor)
                .collect::<alloc::vec::Vec<_>>(),
            [CompetitorId(1), CompetitorId(2), CompetitorId(3)]
        );
    }
}

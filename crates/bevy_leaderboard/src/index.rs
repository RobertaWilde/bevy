use alloc::{collections::BTreeMap, vec::Vec};
use core::{cmp::Ordering, ops::Range};

use crate::{
    leaderboard::ScoreRecord,
    season::{CompetitorId, SeasonId, SubmissionTime},
};

/// A one-based rank within a season.
pub type Rank = u64;

/// One entry in a [`SeasonScoreTimeRankIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RankedScore {
    /// The season this score belongs to.
    pub season: SeasonId,
    /// The competitor who submitted the score.
    pub competitor: CompetitorId,
    /// The score. Negative scores participate normally in the ordering.
    pub score: i64,
    /// The exact submission time used as the first tie-breaker.
    pub submitted_at: SubmissionTime,
    /// The deterministic, one-based rank within `season`.
    pub rank: Rank,
}

/// The canonical `season -> score -> submission time -> rank` index.
///
/// Entries are ordered by:
///
/// 1. season ID, ascending;
/// 2. score, descending;
/// 3. submission time, ascending;
/// 4. competitor ID, ascending.
///
/// Ranks are then assigned from one within each season. This makes equal scores deterministic
/// without collapsing the rows into shared ranks: an earlier submission always ranks ahead of a
/// later one, and identical score/time submissions are ordered by competitor ID.
#[derive(Clone, Debug, Default)]
pub struct SeasonScoreTimeRankIndex {
    entries: Vec<RankedScore>,
    season_ranges: BTreeMap<SeasonId, Range<usize>>,
    rank_lookup: BTreeMap<(SeasonId, CompetitorId), Rank>,
}

impl SeasonScoreTimeRankIndex {
    /// Builds and sorts a new index.
    ///
    /// There must be at most one record for each `(season, competitor)` pair. The
    /// [`crate::Leaderboard`] enforces that invariant; when calling this method directly, duplicate
    /// pairs produce duplicate rows.
    pub fn new(records: impl IntoIterator<Item = ScoreRecord>) -> Self {
        let mut index = Self::default();
        index.rebuild(records);
        index
    }

    /// Rebuilds this index and recomputes every rank.
    ///
    /// This is the reorder performed when a season resets. The existing allocation is reused to
    /// avoid a large temporary allocation during resets.
    pub fn rebuild(&mut self, records: impl IntoIterator<Item = ScoreRecord>) {
        self.entries.clear();
        self.entries
            .extend(records.into_iter().map(|record| RankedScore {
                season: record.season,
                competitor: record.competitor,
                score: record.score,
                submitted_at: record.submitted_at,
                rank: 0,
            }));

        self.entries.sort_unstable_by(compare_entries);
        self.rebuild_ranges_and_ranks();
    }

    /// Returns all ranked entries in canonical order.
    pub fn entries(&self) -> &[RankedScore] {
        &self.entries
    }

    /// Returns the ranked entries for one season.
    pub fn entries_for_season(&self, season: SeasonId) -> &[RankedScore] {
        let Some(range) = self.season_ranges.get(&season) else {
            return &[];
        };
        &self.entries[range.clone()]
    }

    /// Returns the rank of a competitor within a season.
    pub fn rank_of(&self, season: SeasonId, competitor: CompetitorId) -> Option<Rank> {
        self.rank_lookup.get(&(season, competitor)).copied()
    }

    /// Returns the number of indexed scores.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the index contains no scores.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the number of seasons represented in the index.
    pub fn season_count(&self) -> usize {
        self.season_ranges.len()
    }

    fn rebuild_ranges_and_ranks(&mut self) {
        self.season_ranges.clear();
        self.rank_lookup.clear();

        let mut start = 0;
        while start < self.entries.len() {
            let season = self.entries[start].season;
            let end = start + self.entries[start..].partition_point(|entry| entry.season == season);

            for (offset, entry) in self.entries[start..end].iter_mut().enumerate() {
                entry.rank = u64::try_from(offset).unwrap_or(u64::MAX).saturating_add(1);
            }
            for entry in &self.entries[start..end] {
                self.rank_lookup
                    .insert((season, entry.competitor), entry.rank);
            }
            self.season_ranges.insert(season, start..end);
            start = end;
        }
    }
}

fn compare_entries(left: &RankedScore, right: &RankedScore) -> Ordering {
    left.season
        .cmp(&right.season)
        .then_with(|| right.score.cmp(&left.score))
        .then_with(|| left.submitted_at.cmp(&right.submitted_at))
        .then_with(|| left.competitor.cmp(&right.competitor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(season: u64, competitor: u64, score: i64, submitted_at: u64) -> ScoreRecord {
        ScoreRecord {
            season: SeasonId(season),
            competitor: CompetitorId(competitor),
            score,
            submitted_at: SubmissionTime(submitted_at),
        }
    }

    #[test]
    fn equal_scores_use_time_then_id() {
        let index = SeasonScoreTimeRankIndex::new([
            record(1, 9, 100, 10),
            record(1, 3, 100, 10),
            record(1, 8, 100, 5),
            record(1, 1, 120, 20),
        ]);

        let entries = index.entries_for_season(SeasonId(1));
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.competitor, entry.rank))
                .collect::<Vec<_>>(),
            [
                (CompetitorId(1), 1),
                (CompetitorId(8), 2),
                (CompetitorId(3), 3),
                (CompetitorId(9), 4),
            ]
        );
        assert_eq!(index.rank_of(SeasonId(1), CompetitorId(9)), Some(4));
    }

    #[test]
    fn negative_scores_are_not_clamped() {
        let index = SeasonScoreTimeRankIndex::new([
            record(1, 1, -5, 10),
            record(1, 2, 0, 10),
            record(1, 3, -1, 10),
        ]);

        assert_eq!(
            index
                .entries()
                .iter()
                .map(|entry| (entry.score, entry.rank))
                .collect::<Vec<_>>(),
            [(0, 1), (-1, 2), (-5, 3)]
        );
    }

    #[test]
    fn seasons_get_independent_ranks_and_ranges() {
        let index = SeasonScoreTimeRankIndex::new([
            record(2, 1, 5, 200),
            record(1, 1, 10, 100),
            record(2, 2, 7, 201),
            record(1, 2, 20, 101),
        ]);

        assert_eq!(index.season_count(), 2);
        assert_eq!(index.entries_for_season(SeasonId(1)).len(), 2);
        assert_eq!(index.entries_for_season(SeasonId(2)).len(), 2);
        assert_eq!(index.entries_for_season(SeasonId(1))[0].rank, 1);
        assert_eq!(index.entries_for_season(SeasonId(2))[0].rank, 1);
        assert_eq!(index.rank_of(SeasonId(2), CompetitorId(2)), Some(1));
        assert_eq!(index.rank_of(SeasonId(2), CompetitorId(1)), Some(2));
    }
}

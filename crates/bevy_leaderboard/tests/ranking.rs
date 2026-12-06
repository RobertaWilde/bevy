//! Leaderboard integration coverage for tie-breaking, season boundaries, rollbacks, and the
//! million-record reorder budget.

#[cfg(not(debug_assertions))]
use std::time::{Duration, Instant};

use bevy_leaderboard::{
    CompetitorId, Leaderboard, SeasonId, SeasonSchedule, SeasonStart, SubmissionOutcome,
    SubmissionTime,
};
#[cfg(not(debug_assertions))]
use bevy_leaderboard::{ScoreRecord, SeasonScoreTimeRankIndex};

fn two_seasons() -> SeasonSchedule {
    SeasonSchedule::new([
        SeasonStart::new(SeasonId(1), SubmissionTime::from_secs(0)),
        SeasonStart::new(SeasonId(2), SubmissionTime::from_secs(10)),
    ])
    .unwrap()
}

#[test]
fn identical_score_and_time_are_ordered_by_id() {
    let mut leaderboard = Leaderboard::new(two_seasons());
    for competitor in [CompetitorId(30), CompetitorId(10), CompetitorId(20)] {
        leaderboard
            .submit(competitor, 42, SubmissionTime::from_secs(5))
            .unwrap();
    }

    assert_eq!(
        leaderboard
            .entries_for_season(SeasonId(1))
            .iter()
            .map(|entry| (entry.competitor, entry.rank))
            .collect::<Vec<_>>(),
        [
            (CompetitorId(10), 1),
            (CompetitorId(20), 2),
            (CompetitorId(30), 3),
        ]
    );
}

#[test]
fn score_rollback_replaces_and_reorders_the_record() {
    let mut leaderboard = Leaderboard::new(two_seasons());
    leaderboard
        .submit(CompetitorId(1), 90, SubmissionTime::from_secs(1))
        .unwrap();
    leaderboard
        .submit(CompetitorId(2), 80, SubmissionTime::from_secs(2))
        .unwrap();
    leaderboard
        .submit(CompetitorId(3), 70, SubmissionTime::from_secs(3))
        .unwrap();

    assert!(matches!(
        leaderboard
            .submit(CompetitorId(1), 10, SubmissionTime::from_secs(4))
            .unwrap(),
        SubmissionOutcome::Updated {
            previous_score: 90,
            rank: 3,
            ..
        }
    ));
    assert_eq!(leaderboard.rank_of(SeasonId(1), CompetitorId(1)), Some(3));
}

#[test]
fn submission_at_the_exact_boundary_enters_the_new_season() {
    let mut leaderboard = Leaderboard::new(two_seasons());
    leaderboard
        .submit(CompetitorId(1), 50, SubmissionTime::from_secs(9))
        .unwrap();
    leaderboard
        .submit(CompetitorId(2), 50, SubmissionTime::from_secs(10))
        .unwrap();

    assert_eq!(leaderboard.entries_for_season(SeasonId(1)).len(), 1);
    assert_eq!(leaderboard.entries_for_season(SeasonId(2)).len(), 1);
    assert_eq!(leaderboard.rank_of(SeasonId(2), CompetitorId(2)), Some(1));

    let change = leaderboard
        .advance_to(SubmissionTime::from_secs(10))
        .unwrap();
    assert_eq!(change.previous, Some(SeasonId(1)));
    assert_eq!(change.current, SeasonId(2));
    assert_eq!(
        leaderboard.rank_of(SeasonId(1), CompetitorId(1)),
        Some(1),
        "the old season must not lose its rank during reset"
    );
}

#[test]
fn negative_scores_are_ranked_and_retained() {
    let mut leaderboard = Leaderboard::new(two_seasons());
    leaderboard
        .submit(CompetitorId(1), -100, SubmissionTime::from_secs(1))
        .unwrap();
    leaderboard
        .submit(CompetitorId(2), -2, SubmissionTime::from_secs(2))
        .unwrap();
    leaderboard
        .submit(CompetitorId(3), -50, SubmissionTime::from_secs(3))
        .unwrap();

    assert_eq!(
        leaderboard
            .entries_for_season(SeasonId(1))
            .iter()
            .map(|entry| entry.score)
            .collect::<Vec<_>>(),
        [-2, -50, -100]
    );
    assert_eq!(
        leaderboard
            .score(SeasonId(1), CompetitorId(1))
            .unwrap()
            .score,
        -100
    );
}

#[cfg(not(debug_assertions))]
#[test]
fn one_million_score_reorder_is_within_800_ms() {
    const SCORE_COUNT: usize = 1_000_000;
    const SEASON_SIZE: usize = SCORE_COUNT / 4;

    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let records: Vec<_> = (0..SCORE_COUNT)
        .map(|id| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            ScoreRecord {
                season: SeasonId((id / SEASON_SIZE) as u64 + 1),
                competitor: CompetitorId(id as u64),
                score: (seed % 2_001) as i64 - 1_000,
                submitted_at: SubmissionTime(seed.rotate_left(29) % 10_000_000),
            }
        })
        .collect();

    let started = Instant::now();
    let index = SeasonScoreTimeRankIndex::new(records);
    let elapsed = started.elapsed();

    assert_eq!(index.len(), SCORE_COUNT);
    assert_eq!(index.season_count(), 4);
    assert!(
        elapsed <= Duration::from_millis(800),
        "one-million score reorder took {elapsed:?}, exceeding the 800 ms budget"
    );
}

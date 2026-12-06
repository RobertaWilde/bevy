#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]
#![no_std]

//! Deterministic, season-partitioned score leaderboards.
//!
//! The leaderboard uses a single, explicitly ordered
//! [`SeasonScoreTimeRankIndex`]. Within a season, entries are ordered by:
//!
//! 1. score, descending;
//! 2. submission time, ascending (earlier submissions win a tie);
//! 3. competitor ID, ascending.
//!
//! Because the final tie-breaker is unique within a season, every entry has exactly one
//! deterministic rank. Season boundaries are half-open windows: a submission at the exact
//! start of a season belongs to the new season, never the previous one.

extern crate alloc;

mod index;
mod leaderboard;
mod plugin;
mod season;

pub use index::{Rank, RankedScore, SeasonScoreTimeRankIndex};
pub use leaderboard::{
    Leaderboard, LeaderboardError, ScoreRecord, SeasonChange, SubmissionOutcome,
};
pub use plugin::{LeaderboardPlugin, ScoreSubmitted, SeasonChanged};
pub use season::{
    CompetitorId, SeasonId, SeasonSchedule, SeasonScheduleError, SeasonStart, SubmissionTime,
};

/// Commonly used leaderboard types.
pub mod prelude {
    #[doc(hidden)]
    pub use crate::{
        CompetitorId, Leaderboard, LeaderboardPlugin, SeasonId, SeasonSchedule, SeasonStart,
        SubmissionTime,
    };
}

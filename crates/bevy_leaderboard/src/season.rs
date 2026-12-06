use alloc::vec::Vec;
use core::{fmt, time::Duration};

/// A submission timestamp, measured in nanoseconds from an application-defined epoch.
///
/// The epoch is irrelevant to ranking as long as every submission and season boundary uses the
/// same clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubmissionTime(pub u64);

impl SubmissionTime {
    /// Creates a timestamp from whole nanoseconds.
    pub const fn from_nanos(nanos: u64) -> Self {
        Self(nanos)
    }

    /// Creates a timestamp from whole milliseconds.
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis.saturating_mul(1_000_000))
    }

    /// Creates a timestamp from whole seconds.
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs.saturating_mul(1_000_000_000))
    }

    /// Converts a [`Duration`] to nanoseconds, saturating at [`u64::MAX`].
    pub fn from_duration(duration: Duration) -> Self {
        Self(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX))
    }

    /// Returns the timestamp in nanoseconds.
    pub const fn as_nanos(self) -> u64 {
        self.0
    }
}

impl From<u64> for SubmissionTime {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<SubmissionTime> for u64 {
    fn from(value: SubmissionTime) -> Self {
        value.0
    }
}

/// Stable identifier of a season.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeasonId(pub u64);

impl From<u64> for SeasonId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

/// Stable identifier of a competitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CompetitorId(pub u64);

impl From<u64> for CompetitorId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

/// The inclusive start of a season.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeasonStart {
    /// The season that starts at [`Self::starts_at`].
    pub id: SeasonId,
    /// The first instant that belongs to [`Self::id`].
    pub starts_at: SubmissionTime,
}

impl SeasonStart {
    /// Creates a season start.
    pub const fn new(id: SeasonId, starts_at: SubmissionTime) -> Self {
        Self { id, starts_at }
    }
}

/// A chronological sequence of half-open season windows.
///
/// A season with ID `N` starts at its `starts_at` timestamp and ends immediately before the next
/// season's start. Therefore, a submission at exactly a boundary belongs to the new season.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeasonSchedule {
    seasons: Vec<SeasonStart>,
}

impl SeasonSchedule {
    /// Builds a schedule from chronological season starts.
    ///
    /// Both start timestamps and season IDs must be strictly increasing. IDs must also match the
    /// schedule order because the index orders seasons by ID.
    pub fn new(starts: impl IntoIterator<Item = SeasonStart>) -> Result<Self, SeasonScheduleError> {
        let seasons: Vec<_> = starts.into_iter().collect();
        if seasons.is_empty() {
            return Err(SeasonScheduleError::Empty);
        }

        for pair in seasons.windows(2) {
            if pair[1].starts_at <= pair[0].starts_at {
                return Err(SeasonScheduleError::NonIncreasingStartTime {
                    previous: pair[0].starts_at,
                    next: pair[1].starts_at,
                });
            }
            if pair[1].id <= pair[0].id {
                return Err(SeasonScheduleError::NonIncreasingSeasonId {
                    previous: pair[0].id,
                    next: pair[1].id,
                });
            }
        }

        Ok(Self { seasons })
    }

    /// Builds a one-season schedule starting at timestamp zero.
    pub fn single(id: SeasonId) -> Self {
        Self {
            seasons: alloc::vec![SeasonStart::new(id, SubmissionTime(0))],
        }
    }

    /// Returns the season containing `time`.
    ///
    /// A timestamp at the exact start of a season returns that new season. Timestamps before the
    /// first season start return `None`.
    pub fn season_at(&self, time: SubmissionTime) -> Option<SeasonId> {
        let index = self
            .seasons
            .partition_point(|season| season.starts_at <= time);
        index.checked_sub(1).map(|index| self.seasons[index].id)
    }

    /// Returns the start of the first season at or immediately after `time`.
    pub fn next_boundary(&self, time: SubmissionTime) -> Option<SeasonStart> {
        let index = self
            .seasons
            .partition_point(|season| season.starts_at < time);
        self.seasons.get(index).copied()
    }

    /// Returns all season starts in chronological order.
    pub fn starts(&self) -> &[SeasonStart] {
        &self.seasons
    }

    /// Returns the number of seasons in this schedule.
    pub fn len(&self) -> usize {
        self.seasons.len()
    }

    /// Returns `true` if the schedule contains no seasons.
    pub fn is_empty(&self) -> bool {
        self.seasons.is_empty()
    }
}

impl Default for SeasonSchedule {
    fn default() -> Self {
        Self::single(SeasonId(0))
    }
}

/// Errors produced while constructing a [`SeasonSchedule`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeasonScheduleError {
    /// A schedule must contain at least one season.
    Empty,
    /// Season start timestamps must be strictly increasing.
    NonIncreasingStartTime {
        /// The earlier season's start.
        previous: SubmissionTime,
        /// The season whose start is not later than `previous`.
        next: SubmissionTime,
    },
    /// Season IDs must be strictly increasing in schedule order.
    NonIncreasingSeasonId {
        /// The earlier season's ID.
        previous: SeasonId,
        /// The season whose ID is not greater than `previous`.
        next: SeasonId,
    },
}

impl fmt::Display for SeasonScheduleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("a season schedule must not be empty"),
            Self::NonIncreasingStartTime { previous, next } => write!(
                formatter,
                "season start times must strictly increase: {} is not after {}",
                next.0, previous.0
            ),
            Self::NonIncreasingSeasonId { previous, next } => write!(
                formatter,
                "season IDs must strictly increase: {} is not after {}",
                next.0, previous.0
            ),
        }
    }
}

impl core::error::Error for SeasonScheduleError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule() -> SeasonSchedule {
        SeasonSchedule::new([
            SeasonStart::new(SeasonId(1), SubmissionTime(100)),
            SeasonStart::new(SeasonId(2), SubmissionTime(200)),
            SeasonStart::new(SeasonId(3), SubmissionTime(300)),
        ])
        .unwrap()
    }

    #[test]
    fn exact_boundary_belongs_to_the_new_season() {
        let schedule = schedule();
        assert_eq!(schedule.season_at(SubmissionTime(99)), None);
        assert_eq!(schedule.season_at(SubmissionTime(100)), Some(SeasonId(1)));
        assert_eq!(schedule.season_at(SubmissionTime(199)), Some(SeasonId(1)));
        assert_eq!(schedule.season_at(SubmissionTime(200)), Some(SeasonId(2)));
        assert_eq!(schedule.season_at(SubmissionTime(300)), Some(SeasonId(3)));
    }

    #[test]
    fn next_boundary_includes_the_current_instant() {
        let schedule = schedule();
        assert_eq!(
            schedule.next_boundary(SubmissionTime(200)),
            Some(SeasonStart::new(SeasonId(2), SubmissionTime(200)))
        );
        assert_eq!(
            schedule.next_boundary(SubmissionTime(201)),
            Some(SeasonStart::new(SeasonId(3), SubmissionTime(300)))
        );
    }

    #[test]
    fn rejects_non_monotonic_schedules() {
        assert_eq!(SeasonSchedule::new([]), Err(SeasonScheduleError::Empty));
        assert_eq!(
            SeasonSchedule::new([
                SeasonStart::new(SeasonId(2), SubmissionTime(0)),
                SeasonStart::new(SeasonId(1), SubmissionTime(10)),
            ]),
            Err(SeasonScheduleError::NonIncreasingSeasonId {
                previous: SeasonId(2),
                next: SeasonId(1),
            })
        );
        assert_eq!(
            SeasonSchedule::new([
                SeasonStart::new(SeasonId(1), SubmissionTime(10)),
                SeasonStart::new(SeasonId(2), SubmissionTime(10)),
            ]),
            Err(SeasonScheduleError::NonIncreasingStartTime {
                previous: SubmissionTime(10),
                next: SubmissionTime(10),
            })
        );
    }
}

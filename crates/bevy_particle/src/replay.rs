use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use core::fmt;

use crate::seed::ParticleKey;
use crate::state::{FrameTrace, ParticleState, ParticleTraceRecord, ReplayLog};

/// The first kind of divergence found while comparing a recording with a replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayMismatchKind {
    /// The two runs have different numbers of frames.
    FrameCount,
    /// A frame has a different number of particle records.
    RecordCount,
    /// The same particle key appears more than once in one frame.
    DuplicateKey,
    /// A recorded particle is absent from the replay.
    MissingParticle,
    /// The replay contains a particle absent from the recording.
    ExtraParticle,
    /// The particle key exists in both runs but its exact state differs.
    StateMismatch,
    /// The emitter base seed or derived identity lineage differs.
    IdentityMismatch,
}

/// A precise per-particle replay inconsistency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayMismatch {
    /// Frame number where comparison stopped.
    pub frame: u64,
    /// Divergence category.
    pub kind: ReplayMismatchKind,
    /// Particle key involved, when applicable.
    pub key: Option<ParticleKey>,
    /// Expected recorded state.
    pub expected_state: Option<Box<ParticleState>>,
    /// Actual replayed state.
    pub actual_state: Option<Box<ParticleState>>,
    /// Human-readable diagnostic.
    pub detail: String,
}

impl fmt::Display for ReplayMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "particle replay mismatch at frame {}: {}",
            self.frame, self.detail
        )
    }
}

impl core::error::Error for ReplayMismatch {}

/// Summary of a successful full-log comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplayReport {
    /// Number of frames compared.
    pub frames_compared: usize,
    /// Number of matching particle records compared.
    pub particles_compared: usize,
}

impl ReplayLog {
    /// Compares this authoritative recording with an independently replayed log.
    ///
    /// Every frame is checked, and every particle is looked up by its full
    /// `(emitter, seed, particle_index)` key before comparing the exact state bits. The first
    /// mismatch is returned with enough identity/state data to locate the divergent particle.
    pub fn verify_matches(&self, replay: &ReplayLog) -> Result<ReplayReport, ReplayMismatch> {
        let mut report = ReplayReport::default();

        if self.frames.len() != replay.frames.len() {
            let frame = self.frames.get(replay.frames.len()).map_or_else(
                || replay.frames.last().map_or(0, |frame| frame.frame),
                |frame| frame.frame,
            );
            return Err(ReplayMismatch {
                frame,
                kind: ReplayMismatchKind::FrameCount,
                key: None,
                expected_state: None,
                actual_state: None,
                detail: format!(
                    "expected {} frames, replay produced {} frames",
                    self.frames.len(),
                    replay.frames.len()
                ),
            });
        }

        for (expected_frame, actual_frame) in self.frames.iter().zip(replay.frames.iter()) {
            report.frames_compared += 1;
            if expected_frame.frame != actual_frame.frame {
                return Err(ReplayMismatch {
                    frame: expected_frame.frame,
                    kind: ReplayMismatchKind::FrameCount,
                    key: None,
                    expected_state: None,
                    actual_state: None,
                    detail: format!(
                        "frame numbering diverged: expected {}, actual {}",
                        expected_frame.frame, actual_frame.frame
                    ),
                });
            }

            if expected_frame.records.len() != actual_frame.records.len() {
                return Err(ReplayMismatch {
                    frame: expected_frame.frame,
                    kind: ReplayMismatchKind::RecordCount,
                    key: None,
                    expected_state: None,
                    actual_state: None,
                    detail: format!(
                        "frame has {} recorded particles but replay has {}",
                        expected_frame.records.len(),
                        actual_frame.records.len()
                    ),
                });
            }

            let expected_index = index_records(expected_frame)?;
            let actual_index = index_records(actual_frame)?;

            for (key, expected_record) in &expected_index {
                let Some(actual_record) = actual_index.get(key) else {
                    return Err(mismatch(
                        expected_frame.frame,
                        ReplayMismatchKind::MissingParticle,
                        Some(*key),
                        Some(expected_record.state),
                        None,
                        format!("particle {key} exists in recording but is absent from replay"),
                    ));
                };

                if expected_record.state != actual_record.state {
                    return Err(mismatch(
                        expected_frame.frame,
                        ReplayMismatchKind::StateMismatch,
                        Some(*key),
                        Some(expected_record.state),
                        Some(actual_record.state),
                        "particle state bits differ during replay".to_owned(),
                    ));
                }
                if expected_record.emitter_seed != actual_record.emitter_seed {
                    return Err(mismatch(
                        expected_frame.frame,
                        ReplayMismatchKind::IdentityMismatch,
                        Some(*key),
                        Some(expected_record.state),
                        Some(actual_record.state),
                        format!(
                            "emitter base seed differs: expected {}, actual {}",
                            expected_record.emitter_seed, actual_record.emitter_seed
                        ),
                    ));
                }
                report.particles_compared += 1;
            }

            for (key, actual_record) in &actual_index {
                if !expected_index.contains_key(key) {
                    return Err(mismatch(
                        expected_frame.frame,
                        ReplayMismatchKind::ExtraParticle,
                        Some(*key),
                        None,
                        Some(actual_record.state),
                        format!("particle {key} appears in replay but not in recording"),
                    ));
                }
            }
        }

        Ok(report)
    }
}

fn index_records<'a>(
    frame: &'a FrameTrace,
) -> Result<BTreeMap<ParticleKey, &'a ParticleTraceRecord>, ReplayMismatch> {
    let mut index = BTreeMap::new();
    for record in &frame.records {
        let key = record.key();
        if index.insert(key, record).is_some() {
            return Err(ReplayMismatch {
                frame: frame.frame,
                kind: ReplayMismatchKind::DuplicateKey,
                key: Some(key),
                expected_state: Some(Box::new(record.state)),
                actual_state: None,
                detail: "duplicate particle key in one frame".to_owned(),
            });
        }
    }
    Ok(index)
}

fn mismatch(
    frame: u64,
    kind: ReplayMismatchKind,
    key: Option<ParticleKey>,
    expected_state: Option<ParticleState>,
    actual_state: Option<ParticleState>,
    detail: String,
) -> ReplayMismatch {
    ReplayMismatch {
        frame,
        kind,
        key,
        expected_state: expected_state.map(Box::new),
        actual_state: actual_state.map(Box::new),
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::EmitterId;
    use alloc::vec;
    use alloc::vec::Vec;

    fn record(index: u64, position_x: f32) -> ParticleTraceRecord {
        ParticleTraceRecord {
            emitter: EmitterId(1),
            emitter_seed: 42,
            seed: 1000 + index,
            particle_index: index,
            state: ParticleState {
                position: [position_x, 0.0, 0.0],
                velocity: [1.0, 0.0, 0.0],
                age_seconds: 0.0,
                lifetime_seconds: 2.0,
                size: 1.0,
                status: crate::state::ParticleStatus::Alive,
            },
        }
    }

    fn log_with(records: Vec<ParticleTraceRecord>) -> ReplayLog {
        let mut log = ReplayLog::new();
        log.push_frame(FrameTrace { frame: 1, records });
        log
    }

    #[test]
    fn identical_logs_compare_particle_by_particle() {
        let log = log_with(vec![record(0, 1.0), record(1, 2.0)]);
        let report = log.verify_matches(&log.clone()).unwrap();
        assert_eq!(report.frames_compared, 1);
        assert_eq!(report.particles_compared, 2);
    }

    #[test]
    fn state_divergence_reports_exact_particle() {
        let expected = log_with(vec![record(0, 1.0)]);
        let actual = log_with(vec![record(0, 1.0 + f32::EPSILON)]);
        let mismatch = expected.verify_matches(&actual).unwrap_err();
        assert_eq!(mismatch.kind, ReplayMismatchKind::StateMismatch);
        assert_eq!(mismatch.key.unwrap().particle_index, 0);
        assert!(mismatch.expected_state.is_some());
        assert!(mismatch.actual_state.is_some());
    }

    #[test]
    fn missing_and_extra_particles_are_detected() {
        let expected = log_with(vec![record(0, 1.0), record(1, 2.0)]);
        let missing = log_with(vec![record(0, 1.0)]);
        assert_eq!(
            expected.verify_matches(&missing).unwrap_err().kind,
            ReplayMismatchKind::RecordCount
        );

        let actual = log_with(vec![record(0, 1.0), record(2, 3.0)]);
        let mismatch = expected.verify_matches(&actual).unwrap_err();
        assert_eq!(mismatch.kind, ReplayMismatchKind::MissingParticle);
        assert_eq!(mismatch.key.unwrap().particle_index, 1);
    }
}

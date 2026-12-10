//! Stage-aware process and ECS memory diagnostics.
//!
//! Long-running games often retain peak-sized ECS storage after a level or match ends. This plugin
//! samples both the process resident set (the memory the operating system actually charges to the
//! process) and the ECS storage breakdown at stage boundaries. The difference between consecutive
//! samples is attributed to the stage in which the allocation happened.

use alloc::{format, string::String, vec::Vec};
use bevy_app::prelude::*;
use bevy_ecs::{
    message::{Message, MessageReader},
    prelude::*,
    world::World,
};
use bevy_platform::{cell::SyncCell, collections::HashMap, time::Instant};
use sysinfo::{MemoryRefreshKind, ProcessesToUpdate, RefreshKind, System};

use crate::{
    Diagnostic, DiagnosticMeasurement, DiagnosticPath, DiagnosticsStore, RegisterDiagnostic,
    DEFAULT_MAX_HISTORY_LENGTH,
};

/// A memory measurement taken at a named stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySample {
    /// Resident bytes charged to the process, when the platform can report them.
    pub process_resident_bytes: Option<usize>,
    /// The ECS storage breakdown at this point.
    pub ecs: bevy_ecs::memory::WorldMemoryUsage,
}

/// Growth between two [`MemorySample`]s.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryGrowth {
    /// Change in process resident bytes.
    pub process_resident_bytes: i64,
    /// Change in ECS allocated bytes.
    pub ecs_allocated_bytes: i64,
    /// Change in bytes occupied by live ECS data.
    pub ecs_used_bytes: i64,
}

/// Accumulated memory growth attributed to one stage.
#[derive(Debug, Clone, Default)]
pub struct MemoryStageStats {
    /// Number of times this stage was sampled.
    pub samples: u64,
    /// Growth since the previous stage sample.
    pub last: MemoryGrowth,
    /// Largest positive growth observed for this stage.
    pub max: MemoryGrowth,
    /// Sum of all growth observed for this stage.
    pub total: MemoryGrowth,
}

/// Tracks process and ECS memory at named stage boundaries.
///
/// The first sample becomes the baseline. Every later sample is compared with the previous one and
/// attributed to the stage that was sampled. This makes retained storage and per-stage allocation
/// spikes visible without requiring a heap profiler.
#[derive(Resource, Debug, Default)]
pub struct MemoryTracker {
    baseline: Option<MemorySample>,
    previous: Option<MemorySample>,
    last_stage: Option<String>,
    last_growth: MemoryGrowth,
    stages: HashMap<String, MemoryStageStats>,
}

impl MemoryTracker {
    /// The baseline sample, taken at the first observed stage.
    pub fn baseline(&self) -> Option<MemorySample> {
        self.baseline
    }

    /// The most recent sample.
    pub fn previous(&self) -> Option<MemorySample> {
        self.previous
    }

    /// The most recent growth measurement.
    pub fn last_growth(&self) -> MemoryGrowth {
        self.last_growth
    }

    /// The stage that produced the most recent sample.
    pub fn last_stage(&self) -> Option<&str> {
        self.last_stage.as_deref()
    }

    /// Growth since the baseline sample.
    pub fn growth_since_baseline(&self) -> Option<MemoryGrowth> {
        Some(growth_between(self.baseline?, self.previous?))
    }

    /// Statistics for all stages seen so far.
    pub fn stages(&self) -> impl Iterator<Item = (&str, &MemoryStageStats)> {
        self.stages
            .iter()
            .map(|(stage, stats)| (stage.as_str(), stats))
    }

    /// Statistics for one stage.
    pub fn stage(&self, stage: &str) -> Option<&MemoryStageStats> {
        self.stages.get(stage)
    }

    /// Records a sample for `stage` and returns the growth since the previous sample.
    pub fn record(&mut self, stage: impl Into<String>, sample: MemorySample) -> MemoryGrowth {
        let stage = stage.into();
        let attribution = Some(stage.clone());
        self.record_inner(stage, attribution, sample)
    }

    /// Records an automatic boundary sample. The growth belongs to the stage that was sampled
    /// previously, because that stage was running for the whole interval.
    fn record_boundary(&mut self, stage: &'static str, sample: MemorySample) -> MemoryGrowth {
        let attribution = self.last_stage.clone();
        self.record_inner(stage.into(), attribution, sample)
    }

    fn record_inner(
        &mut self,
        sample_stage: String,
        attribution: Option<String>,
        sample: MemorySample,
    ) -> MemoryGrowth {
        let growth = self
            .previous
            .map_or_else(MemoryGrowth::default, |previous| {
                growth_between(previous, sample)
            });

        self.baseline.get_or_insert(sample);
        self.previous = Some(sample);
        self.last_growth = growth;
        self.last_stage = Some(sample_stage);

        if let Some(stage) = attribution {
            let stats = self.stages.entry(stage).or_default();
            stats.samples += 1;
            stats.last = growth;
            stats.max.process_resident_bytes = stats
                .max
                .process_resident_bytes
                .max(growth.process_resident_bytes);
            stats.max.ecs_allocated_bytes = stats
                .max
                .ecs_allocated_bytes
                .max(growth.ecs_allocated_bytes);
            stats.max.ecs_used_bytes = stats.max.ecs_used_bytes.max(growth.ecs_used_bytes);
            stats.total.process_resident_bytes = stats
                .total
                .process_resident_bytes
                .saturating_add(growth.process_resident_bytes);
            stats.total.ecs_allocated_bytes = stats
                .total
                .ecs_allocated_bytes
                .saturating_add(growth.ecs_allocated_bytes);
            stats.total.ecs_used_bytes = stats
                .total
                .ecs_used_bytes
                .saturating_add(growth.ecs_used_bytes);
        }

        growth
    }

    /// Starts a new baseline at the most recent sample.
    pub fn reset_baseline(&mut self) {
        self.baseline = self.previous;
        self.last_growth = MemoryGrowth::default();
    }
}

fn growth_between(previous: MemorySample, current: MemorySample) -> MemoryGrowth {
    MemoryGrowth {
        process_resident_bytes: difference_i64(
            previous.process_resident_bytes,
            current.process_resident_bytes,
        ),
        ecs_allocated_bytes: difference_i64(
            Some(previous.ecs.total.allocated_bytes),
            Some(current.ecs.total.allocated_bytes),
        ),
        ecs_used_bytes: difference_i64(
            Some(previous.ecs.total.used_bytes),
            Some(current.ecs.total.used_bytes),
        ),
    }
}

fn difference_i64(previous: Option<usize>, current: Option<usize>) -> i64 {
    match (previous, current) {
        (Some(previous), Some(current)) => current as i64 - previous as i64,
        _ => 0,
    }
}

/// Sends a user-defined memory checkpoint.
///
/// Checkpoints are sampled at the end of the frame. Use them for game-specific stages such as
/// `"match/load"`, `"match/play"`, and `"match/unload"`.
#[derive(Message, Debug, Clone)]
pub struct MemoryCheckpoint {
    /// The stage name shown in stage diagnostics.
    pub stage: String,
}

impl MemoryCheckpoint {
    /// Creates a checkpoint for `stage`.
    pub fn new(stage: impl Into<String>) -> Self {
        Self {
            stage: stage.into(),
        }
    }
}

#[derive(Resource)]
struct MemoryDiagnosticsSettings {
    max_history_length: usize,
    auto_reclaim: bool,
    reclaim_min_slack_bytes: usize,
}

#[derive(Resource)]
struct ProcessMemorySampler {
    system: Option<SyncCell<System>>,
    pid: Option<sysinfo::Pid>,
}

impl ProcessMemorySampler {
    fn new() -> Self {
        let system = System::new_with_specifics(
            RefreshKind::nothing().with_memory(MemoryRefreshKind::everything()),
        )
        .ok()
        .map(SyncCell::new);
        Self {
            system,
            pid: sysinfo::get_current_pid().ok(),
        }
    }

    fn resident_bytes(&mut self) -> Option<usize> {
        let pid = self.pid?;
        let system = self.system.as_mut()?.get();
        system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
        system.process(pid).map(|process| process.memory() as usize)
    }
}

/// Adds stage-aware process and ECS memory diagnostics.
///
/// The plugin records [`MemoryDiagnosticsPlugin::PROCESS_RESIDENT_BYTES`] from the operating
/// system's resident-set accounting and [`MemoryDiagnosticsPlugin::ECS_ALLOCATED_BYTES`] from
/// [`World::memory_usage`]. Per-stage deltas make it possible to identify whether growth happens
/// while loading, updating, post-processing, or unloading a level.
///
/// By default, unused ECS storage is reclaimed in [`Last`] once it exceeds a small slack threshold.
/// This prevents a level's peak table capacities from remaining allocated for the rest of the
/// process. Disable it with [`Self::without_auto_reclaim`] if an application prefers to control
/// shrinking manually with [`World::shrink_storage_to_fit`].
#[derive(Debug, Clone)]
pub struct MemoryDiagnosticsPlugin {
    /// Number of measurements retained by each diagnostic.
    pub max_history_length: usize,
    /// Whether to shrink unused ECS capacity automatically.
    pub auto_reclaim: bool,
    /// Minimum unused bytes before automatic reclamation runs.
    pub reclaim_min_slack_bytes: usize,
}

impl Default for MemoryDiagnosticsPlugin {
    fn default() -> Self {
        Self {
            max_history_length: DEFAULT_MAX_HISTORY_LENGTH,
            auto_reclaim: true,
            reclaim_min_slack_bytes: 64 * 1024,
        }
    }
}

impl MemoryDiagnosticsPlugin {
    /// Current resident bytes charged to the process.
    pub const PROCESS_RESIDENT_BYTES: DiagnosticPath =
        DiagnosticPath::const_new("memory/process_resident_bytes");
    /// Bytes allocated by ECS storage.
    pub const ECS_ALLOCATED_BYTES: DiagnosticPath =
        DiagnosticPath::const_new("memory/ecs_allocated_bytes");
    /// Bytes occupied by live ECS data.
    pub const ECS_USED_BYTES: DiagnosticPath = DiagnosticPath::const_new("memory/ecs_used_bytes");
    /// Bytes allocated by ECS storage but not occupied by live data.
    pub const ECS_SLACK_BYTES: DiagnosticPath = DiagnosticPath::const_new("memory/ecs_slack_bytes");
    /// Growth in process resident bytes since the previous stage sample.
    pub const PROCESS_RESIDENT_DELTA_BYTES: DiagnosticPath =
        DiagnosticPath::const_new("memory/process_resident_delta_bytes");
    /// Growth in ECS allocated bytes since the previous stage sample.
    pub const ECS_ALLOCATED_DELTA_BYTES: DiagnosticPath =
        DiagnosticPath::const_new("memory/ecs_allocated_delta_bytes");
    /// Growth in process resident bytes since the baseline sample.
    pub const PROCESS_RESIDENT_GROWTH_BYTES: DiagnosticPath =
        DiagnosticPath::const_new("memory/process_resident_growth_bytes");
    /// Growth in ECS allocated bytes since the baseline sample.
    pub const ECS_ALLOCATED_GROWTH_BYTES: DiagnosticPath =
        DiagnosticPath::const_new("memory/ecs_allocated_growth_bytes");

    /// Disables automatic ECS storage reclamation.
    pub fn without_auto_reclaim(mut self) -> Self {
        self.auto_reclaim = false;
        self
    }

    /// Sets the minimum unused ECS bytes that trigger automatic reclamation.
    pub fn with_reclaim_threshold(mut self, bytes: usize) -> Self {
        self.reclaim_min_slack_bytes = bytes;
        self
    }

    /// Returns the diagnostic path for a stage's resident-memory delta.
    pub fn stage_resident_delta_path(stage: &str) -> DiagnosticPath {
        DiagnosticPath::new(format!(
            "memory/stage/{}/resident_delta_bytes",
            sanitize_stage(stage)
        ))
    }

    /// Returns the diagnostic path for a stage's ECS allocated-memory delta.
    pub fn stage_ecs_delta_path(stage: &str) -> DiagnosticPath {
        DiagnosticPath::new(format!(
            "memory/stage/{}/ecs_allocated_delta_bytes",
            sanitize_stage(stage)
        ))
    }

    /// Returns the diagnostic path for a stage's maximum ECS allocation spike.
    pub fn stage_ecs_peak_path(stage: &str) -> DiagnosticPath {
        DiagnosticPath::new(format!(
            "memory/stage/{}/ecs_allocated_peak_bytes",
            sanitize_stage(stage)
        ))
    }

    /// Returns the diagnostic path for a stage's maximum resident-memory spike.
    pub fn stage_resident_peak_path(stage: &str) -> DiagnosticPath {
        DiagnosticPath::new(format!(
            "memory/stage/{}/resident_peak_bytes",
            sanitize_stage(stage)
        ))
    }
}

impl Plugin for MemoryDiagnosticsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(MemoryTracker::default())
            .insert_resource(ProcessMemorySampler::new())
            .insert_resource(MemoryDiagnosticsSettings {
                max_history_length: self.max_history_length,
                auto_reclaim: self.auto_reclaim,
                reclaim_min_slack_bytes: self.reclaim_min_slack_bytes,
            })
            .add_message::<MemoryCheckpoint>()
            .register_diagnostic(
                Diagnostic::new(Self::PROCESS_RESIDENT_BYTES)
                    .with_suffix("B")
                    .with_max_history_length(self.max_history_length),
            )
            .register_diagnostic(
                Diagnostic::new(Self::ECS_ALLOCATED_BYTES)
                    .with_suffix("B")
                    .with_max_history_length(self.max_history_length),
            )
            .register_diagnostic(
                Diagnostic::new(Self::ECS_USED_BYTES)
                    .with_suffix("B")
                    .with_max_history_length(self.max_history_length),
            )
            .register_diagnostic(
                Diagnostic::new(Self::ECS_SLACK_BYTES)
                    .with_suffix("B")
                    .with_max_history_length(self.max_history_length),
            )
            .register_diagnostic(
                Diagnostic::new(Self::PROCESS_RESIDENT_DELTA_BYTES)
                    .with_suffix("B")
                    .with_max_history_length(self.max_history_length),
            )
            .register_diagnostic(
                Diagnostic::new(Self::ECS_ALLOCATED_DELTA_BYTES)
                    .with_suffix("B")
                    .with_max_history_length(self.max_history_length),
            )
            .register_diagnostic(
                Diagnostic::new(Self::PROCESS_RESIDENT_GROWTH_BYTES)
                    .with_suffix("B")
                    .with_max_history_length(self.max_history_length),
            )
            .register_diagnostic(
                Diagnostic::new(Self::ECS_ALLOCATED_GROWTH_BYTES)
                    .with_suffix("B")
                    .with_max_history_length(self.max_history_length),
            )
            .add_systems(PreStartup, sample_pre_startup)
            .add_systems(Startup, sample_startup)
            .add_systems(PostStartup, sample_post_startup)
            .add_systems(First, sample_first)
            .add_systems(PreUpdate, sample_pre_update)
            .add_systems(RunFixedMainLoop, sample_fixed_loop)
            .add_systems(Update, (sample_update, apply_checkpoints))
            .add_systems(SpawnScene, sample_scene_spawn)
            .add_systems(PostUpdate, sample_post_update)
            .add_systems(
                Last,
                (sample_last, publish_diagnostics, reclaim_storage).chain(),
            );
    }
}

fn sanitize_stage(stage: &str) -> String {
    stage
        .chars()
        .map(|character| match character {
            '/' | '\\' | ' ' => '_',
            character => character,
        })
        .collect()
}

fn record_stage(world: &mut World, stage: &'static str) {
    let usage = world.memory_usage();
    let resident_bytes = world
        .get_resource_mut::<ProcessMemorySampler>()
        .and_then(|mut sampler| sampler.resident_bytes());
    world.resource_mut::<MemoryTracker>().record_boundary(
        stage,
        MemorySample {
            process_resident_bytes: resident_bytes,
            ecs: usage,
        },
    );
}

fn sample_pre_startup(world: &mut World) {
    record_stage(world, "PreStartup");
}

fn sample_startup(world: &mut World) {
    record_stage(world, "Startup");
}

fn sample_post_startup(world: &mut World) {
    record_stage(world, "PostStartup");
}

fn sample_first(world: &mut World) {
    record_stage(world, "First");
}

fn sample_pre_update(world: &mut World) {
    record_stage(world, "PreUpdate");
}

fn sample_fixed_loop(world: &mut World) {
    record_stage(world, "RunFixedMainLoop");
}

fn sample_update(world: &mut World) {
    record_stage(world, "Update");
}

fn sample_scene_spawn(world: &mut World) {
    record_stage(world, "SpawnScene");
}

fn sample_post_update(world: &mut World) {
    record_stage(world, "PostUpdate");
}

fn sample_last(world: &mut World) {
    record_stage(world, "Last");
}

fn apply_checkpoints(
    mut reader: MessageReader<MemoryCheckpoint>,
    mut params: ParamSet<(&World, ResMut<MemoryTracker>, ResMut<ProcessMemorySampler>)>,
) {
    let stages: Vec<String> = reader
        .read()
        .map(|checkpoint| checkpoint.stage.clone())
        .collect();
    for stage in stages {
        let usage = params.p0().memory_usage();
        let resident_bytes = params.p2().resident_bytes();
        params.p1().record(
            stage,
            MemorySample {
                process_resident_bytes: resident_bytes,
                ecs: usage,
            },
        );
    }
}

fn publish_diagnostics(
    tracker: Res<MemoryTracker>,
    settings: Res<MemoryDiagnosticsSettings>,
    mut diagnostics: ResMut<DiagnosticsStore>,
) {
    let Some(sample) = tracker.previous() else {
        return;
    };

    if let Some(bytes) = sample.process_resident_bytes {
        add_measurement(
            &mut diagnostics,
            &MemoryDiagnosticsPlugin::PROCESS_RESIDENT_BYTES,
            bytes as f64,
        );
    }
    add_measurement(
        &mut diagnostics,
        &MemoryDiagnosticsPlugin::ECS_ALLOCATED_BYTES,
        sample.ecs.total.allocated_bytes as f64,
    );
    add_measurement(
        &mut diagnostics,
        &MemoryDiagnosticsPlugin::ECS_USED_BYTES,
        sample.ecs.total.used_bytes as f64,
    );
    add_measurement(
        &mut diagnostics,
        &MemoryDiagnosticsPlugin::ECS_SLACK_BYTES,
        sample.ecs.total.slack_bytes() as f64,
    );

    if let Some(growth) = tracker.growth_since_baseline() {
        add_measurement(
            &mut diagnostics,
            &MemoryDiagnosticsPlugin::PROCESS_RESIDENT_GROWTH_BYTES,
            growth.process_resident_bytes as f64,
        );
        add_measurement(
            &mut diagnostics,
            &MemoryDiagnosticsPlugin::ECS_ALLOCATED_GROWTH_BYTES,
            growth.ecs_allocated_bytes as f64,
        );
    }

    let mut stages: Vec<_> = tracker.stages().collect();
    stages.sort_unstable_by_key(|(stage, _)| *stage);
    for (stage, stats) in stages {
        let resident_path = MemoryDiagnosticsPlugin::stage_resident_delta_path(stage);
        let ecs_path = MemoryDiagnosticsPlugin::stage_ecs_delta_path(stage);
        let ecs_peak_path = MemoryDiagnosticsPlugin::stage_ecs_peak_path(stage);
        let resident_peak_path = MemoryDiagnosticsPlugin::stage_resident_peak_path(stage);
        for path in [
            &resident_path,
            &ecs_path,
            &ecs_peak_path,
            &resident_peak_path,
        ] {
            if diagnostics.get(path).is_none() {
                diagnostics.add(
                    Diagnostic::new(path.clone())
                        .with_suffix("B")
                        .with_max_history_length(settings.max_history_length),
                );
            }
        }

        add_measurement(
            &mut diagnostics,
            &resident_path,
            stats.last.process_resident_bytes as f64,
        );
        add_measurement(
            &mut diagnostics,
            &ecs_path,
            stats.last.ecs_allocated_bytes as f64,
        );
        add_measurement(
            &mut diagnostics,
            &ecs_peak_path,
            stats.max.ecs_allocated_bytes as f64,
        );
        add_measurement(
            &mut diagnostics,
            &resident_peak_path,
            stats.max.process_resident_bytes as f64,
        );
    }

    let last_growth = tracker.last_growth();
    add_measurement(
        &mut diagnostics,
        &MemoryDiagnosticsPlugin::PROCESS_RESIDENT_DELTA_BYTES,
        last_growth.process_resident_bytes as f64,
    );
    add_measurement(
        &mut diagnostics,
        &MemoryDiagnosticsPlugin::ECS_ALLOCATED_DELTA_BYTES,
        last_growth.ecs_allocated_bytes as f64,
    );
}

fn add_measurement(store: &mut DiagnosticsStore, path: &DiagnosticPath, value: f64) {
    if let Some(diagnostic) = store.get_mut(path)
        && diagnostic.is_enabled
    {
        diagnostic.add_measurement(DiagnosticMeasurement {
            time: Instant::now(),
            value,
        });
    }
}

fn reclaim_storage(world: &mut World) {
    let (auto_reclaim, min_slack) = {
        let settings = world.resource::<MemoryDiagnosticsSettings>();
        (settings.auto_reclaim, settings.reclaim_min_slack_bytes)
    };
    if !auto_reclaim {
        return;
    }

    let before = world.memory_usage();
    if before.total.slack_bytes() < min_slack {
        return;
    }

    world.shrink_storage_to_fit();
    let usage = world.memory_usage();
    let resident_bytes = world
        .get_resource_mut::<ProcessMemorySampler>()
        .and_then(|mut sampler| sampler.resident_bytes());
    world.resource_mut::<MemoryTracker>().record(
        "Reclaim",
        MemorySample {
            process_resident_bytes: resident_bytes,
            ecs: usage,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::App;
    use bevy_ecs::memory::{StorageMemory, WorldMemoryUsage};
    use bevy_ecs::prelude::Component;

    fn sample(resident: usize, allocated: usize, used: usize) -> MemorySample {
        MemorySample {
            process_resident_bytes: Some(resident),
            ecs: WorldMemoryUsage::from_parts(
                StorageMemory::new(allocated, used),
                StorageMemory::default(),
                StorageMemory::default(),
                StorageMemory::default(),
            ),
        }
    }

    #[test]
    fn growth_is_attributed_to_the_stage_that_allocated_it() {
        let mut tracker = MemoryTracker::default();

        assert_eq!(
            tracker.record("match/load", sample(1_000, 400, 300)),
            MemoryGrowth::default()
        );
        assert_eq!(
            tracker.record("match/play", sample(1_250, 700, 500)),
            MemoryGrowth {
                process_resident_bytes: 250,
                ecs_allocated_bytes: 300,
                ecs_used_bytes: 200,
            }
        );
        assert_eq!(
            tracker.record("match/unload", sample(1_050, 450, 100)),
            MemoryGrowth {
                process_resident_bytes: -200,
                ecs_allocated_bytes: -250,
                ecs_used_bytes: -400,
            }
        );

        let play = tracker.stage("match/play").unwrap();
        assert_eq!(play.samples, 1);
        assert_eq!(play.last.ecs_allocated_bytes, 300);
        assert_eq!(play.max.ecs_allocated_bytes, 300);
        assert_eq!(
            tracker.growth_since_baseline().unwrap(),
            MemoryGrowth {
                process_resident_bytes: 50,
                ecs_allocated_bytes: 50,
                ecs_used_bytes: -200,
            }
        );
    }

    #[test]
    fn resetting_the_baseline_measures_later_growth_against_the_new_point() {
        let mut tracker = MemoryTracker::default();
        tracker.record("warmup", sample(1_000, 500, 400));
        tracker.record("round/start", sample(1_100, 600, 450));
        tracker.reset_baseline();
        tracker.record("round/end", sample(1_150, 650, 300));

        assert_eq!(
            tracker.growth_since_baseline().unwrap(),
            MemoryGrowth {
                process_resident_bytes: 50,
                ecs_allocated_bytes: 50,
                ecs_used_bytes: -150,
            }
        );
    }

    #[test]
    fn plugin_samples_schedules_and_registers_diagnostics() {
        let mut app = App::new();
        app.add_plugins(MemoryDiagnosticsPlugin::default().without_auto_reclaim());
        app.world_mut().spawn_empty();
        app.update();

        let tracker = app.world().resource::<MemoryTracker>();
        let baseline = tracker.baseline().expect("startup should take a baseline");
        if let Some(resident) = baseline.process_resident_bytes {
            assert!(resident > 0);
        }
        assert!(tracker.stage("Startup").is_some());
        assert!(tracker.stage("First").is_some());
        assert_eq!(tracker.last_stage(), Some("Last"));

        let diagnostics = app.world().resource::<DiagnosticsStore>();
        assert!(diagnostics
            .get(&MemoryDiagnosticsPlugin::PROCESS_RESIDENT_BYTES)
            .is_some());
        assert!(diagnostics
            .get(&MemoryDiagnosticsPlugin::ECS_ALLOCATED_BYTES)
            .is_some());
    }

    #[test]
    fn plugin_reclaims_unused_table_capacity() {
        #[derive(Component)]
        #[allow(dead_code)]
        struct Allocation([u64; 64]);

        let mut app = App::new();
        app.add_plugins(MemoryDiagnosticsPlugin::default().with_reclaim_threshold(0));
        for _ in 0..1_000 {
            app.world_mut().spawn(Allocation([0; 64]));
        }
        assert!(app.world().table_memory_usage().slack_bytes() > 0);

        app.update();

        assert_eq!(app.world().table_memory_usage().slack_bytes(), 0);
        assert!(app
            .world()
            .resource::<MemoryTracker>()
            .stage("Reclaim")
            .is_some());
    }
}

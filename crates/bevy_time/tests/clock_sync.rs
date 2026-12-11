//! Integration tests for client/server monotonic clock synchronization.

use bevy_time::clock_sync::{ClockSync, ClockSyncConfig, ClockSyncError, ClockSyncResponse};
use core::time::Duration;
use std::time::Instant;

const NANOS_PER_SEC: i128 = 1_000_000_000;

#[derive(Debug, Clone, Copy)]
struct SimulatedServer {
    offset_nanos: i128,
    rate_ppb: i128,
}

impl SimulatedServer {
    fn time_at(self, client_time: Duration) -> Duration {
        let client_ns = duration_nanos(client_time);
        let adjusted = client_ns + div_round(client_ns * self.rate_ppb, NANOS_PER_SEC);
        duration_from_nanos(self.offset_nanos + adjusted)
    }
}

fn duration_nanos(duration: Duration) -> i128 {
    i128::from(duration.as_secs()) * NANOS_PER_SEC + i128::from(duration.subsec_nanos())
}

fn duration_from_nanos(nanos: i128) -> Duration {
    assert!(nanos >= 0);
    Duration::new(
        (nanos / NANOS_PER_SEC) as u64,
        (nanos % NANOS_PER_SEC) as u32,
    )
}

fn signed_nanos(value: Duration) -> i128 {
    duration_nanos(value)
}

fn div_round(numerator: i128, denominator: i128) -> i128 {
    if numerator >= 0 {
        (numerator + denominator / 2) / denominator
    } else {
        -((-numerator + denominator / 2) / denominator)
    }
}

fn exchange(
    client: &ClockSync,
    server: SimulatedServer,
    client_send: Duration,
    downstream: Duration,
    server_processing: Duration,
    upstream: Duration,
) -> Result<Duration, ClockSyncError> {
    let request = client.client_request(client_send);
    let server_receive = server.time_at(client_send + downstream);
    let server_send = server_receive + server_processing;
    let response = request.respond(server_receive, server_send);
    let client_receive = client_send + downstream + server_processing + upstream;
    client.client_receive(response, client_receive)?;
    Ok(client_receive)
}

#[test]
fn estimates_offset_and_maps_both_directions() {
    let client = ClockSync::default();
    let server = SimulatedServer {
        offset_nanos: 2 * NANOS_PER_SEC,
        rate_ppb: 0,
    };
    let send = Duration::from_secs(4);
    let receive = exchange(
        &client,
        server,
        send,
        Duration::from_millis(5),
        Duration::from_millis(2),
        Duration::from_millis(5),
    )
    .unwrap();

    let estimate = client.estimate().unwrap();
    assert_eq!(estimate.offset_nanos, 2_000_000_000);
    assert_eq!(estimate.round_trip, Duration::from_millis(10));
    assert_eq!(estimate.uncertainty, Duration::from_millis(5));
    assert_eq!(client.server_time_at(send).unwrap(), server.time_at(send));
    assert_eq!(
        client.client_time_at(server.time_at(receive)).unwrap(),
        receive
    );
}

#[test]
fn stays_within_fifty_milliseconds_after_one_day() {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    const STEP: Duration = Duration::from_secs(10);
    const TWO_SECONDS_PER_DAY_PPB: i128 = 2_000_000_000 / 86_400;

    let client = ClockSync::new(ClockSyncConfig::default());
    let server = SimulatedServer {
        offset_nanos: 2 * NANOS_PER_SEC,
        rate_ppb: TWO_SECONDS_PER_DAY_PPB,
    };

    let mut now = Duration::ZERO;
    while now <= DAY {
        let step = now.as_secs() / STEP.as_secs();
        let mut downstream_micros = 10_000 + (step * 7_919) % 2_500;
        let upstream_micros = 10_000 + (step * 104_729) % 2_500;
        if step.is_multiple_of(97) {
            downstream_micros += 30_000;
        }
        exchange(
            &client,
            server,
            now,
            Duration::from_micros(downstream_micros),
            Duration::from_micros(300),
            Duration::from_micros(upstream_micros),
        )
        .unwrap();
        now += STEP;
    }

    let estimate = client.estimate().unwrap();
    assert!(
        (estimate.skew_ppb - TWO_SECONDS_PER_DAY_PPB as i64).abs() < 500,
        "estimated skew {} ppb",
        estimate.skew_ppb
    );

    let mapped = client.server_time_at(DAY).unwrap();
    let expected = server.time_at(DAY);
    let error = (signed_nanos(mapped) - signed_nanos(expected)).abs();
    assert!(
        error < 50_000_000,
        "clock error after one day was {error} ns"
    );

    let mapped_back = client.client_time_at(expected).unwrap();
    let inverse_error = (signed_nanos(mapped_back) - signed_nanos(DAY)).abs();
    assert!(
        inverse_error < 50_000_000,
        "inverse clock error after one day was {inverse_error} ns"
    );
}

#[test]
fn reconnect_rebuilds_alignment_and_rejects_old_responses() {
    let client = ClockSync::default();
    let old_server = SimulatedServer {
        offset_nanos: 2 * NANOS_PER_SEC,
        rate_ppb: 0,
    };
    exchange(
        &client,
        old_server,
        Duration::from_secs(1),
        Duration::from_millis(5),
        Duration::ZERO,
        Duration::from_millis(5),
    )
    .unwrap();
    assert!(client.is_synchronized());

    let stale_request = client.client_request(Duration::from_secs(2));
    let stale_response: ClockSyncResponse =
        stale_request.respond(Duration::from_secs(100), Duration::from_secs(100));

    let old_session = client.session();
    let new_session = client.reconnect();
    assert_ne!(old_session, new_session);
    assert!(!client.is_synchronized());
    assert_eq!(
        client.client_receive(stale_response, Duration::from_secs(2)),
        Err(ClockSyncError::StaleSession)
    );

    let new_server = SimulatedServer {
        offset_nanos: 10 * NANOS_PER_SEC,
        rate_ppb: 0,
    };
    exchange(
        &client,
        new_server,
        Duration::from_secs(3),
        Duration::from_millis(5),
        Duration::ZERO,
        Duration::from_millis(5),
    )
    .unwrap();

    assert_eq!(
        client.server_time_at(Duration::from_secs(3)).unwrap(),
        Duration::from_secs(13)
    );
}

#[test]
fn concurrent_sync_and_reads_are_race_free() {
    let client = ClockSync::new(ClockSyncConfig {
        max_samples: 2048,
        max_in_flight: 8,
        ..ClockSyncConfig::default()
    });
    let server = SimulatedServer {
        offset_nanos: 2 * NANOS_PER_SEC,
        rate_ppb: 0,
    };

    let mut writers = Vec::new();
    for thread in 0..4_u64 {
        let client = client.clone();
        writers.push(std::thread::spawn(move || {
            for sequence in 0..500_u64 {
                let send = Duration::from_micros(thread * 500_000 + sequence * 1_000);
                exchange(
                    &client,
                    server,
                    send,
                    Duration::from_millis(2),
                    Duration::from_micros(100),
                    Duration::from_millis(3),
                )
                .unwrap();
            }
        }));
    }

    let mut readers = Vec::new();
    for _ in 0..4 {
        let client = client.clone();
        let expected = duration_nanos(server.time_at(Duration::from_secs(1)));
        readers.push(std::thread::spawn(move || {
            for _ in 0..20_000 {
                if let Some(mapped) = client.server_time_at(Duration::from_secs(1)) {
                    assert!((signed_nanos(mapped) - expected).abs() < 50_000_000);
                }
            }
        }));
    }

    for writer in writers {
        writer.join().unwrap();
    }
    for reader in readers {
        reader.join().unwrap();
    }

    let mapped = client.server_time_at(Duration::from_secs(1)).unwrap();
    let error = (signed_nanos(mapped) - signed_nanos(server.time_at(Duration::from_secs(1)))).abs();
    assert!(error < 1_000_000, "concurrent clock error was {error} ns");
}

#[test]
fn per_frame_poll_and_read_are_well_below_budget() {
    let client = ClockSync::default();
    let server = SimulatedServer {
        offset_nanos: 2 * NANOS_PER_SEC,
        rate_ppb: 0,
    };
    exchange(
        &client,
        server,
        Duration::ZERO,
        Duration::from_millis(5),
        Duration::ZERO,
        Duration::from_millis(5),
    )
    .unwrap();

    assert!(client.poll_request(Duration::ZERO).is_some());

    let iterations = 100_000;
    let start = Instant::now();
    for _ in 0..iterations {
        assert_eq!(client.poll_request(Duration::from_millis(1)), None);
        assert!(client.server_time_at(Duration::from_millis(1)).is_some());
    }
    let elapsed = start.elapsed();
    let per_frame = elapsed / iterations;
    assert!(
        per_frame < Duration::from_micros(200),
        "per-frame cost was {per_frame:?}"
    );
}

#[test]
fn poll_request_is_rate_limited() {
    let client = ClockSync::new(ClockSyncConfig {
        sync_interval: Duration::from_secs(10),
        ..ClockSyncConfig::default()
    });

    assert!(client.poll_request(Duration::from_secs(1)).is_some());
    assert!(client.poll_request(Duration::from_secs(2)).is_none());
    assert!(client.poll_request(Duration::from_secs(11)).is_some());
}

# Bevy Time

[![License](https://img.shields.io/badge/license-MIT%2FApache-blue.svg)](https://github.com/bevyengine/bevy#license)
[![Crates.io](https://img.shields.io/crates/v/bevy.svg)](https://crates.io/crates/bevy_time)
[![Downloads](https://img.shields.io/crates/d/bevy_time.svg)](https://crates.io/crates/bevy_time)
[![Docs](https://docs.rs/bevy_time/badge.svg)](https://docs.rs/bevy_time/latest/bevy_time/)
[![Discord](https://img.shields.io/discord/691052431525675048.svg?label=&logo=discord&logoColor=ffffff&color=7389D8&labelColor=6A7EC2)](https://discord.gg/bevy)

The built-in timekeeping plugin for the Bevy game engine.

## Client/server clock synchronization

`ClockSync` estimates both the offset and the relative frequency error between
client and server monotonic clocks. It performs NTP-style four-timestamp
exchanges, keeps a long sample history for drift correction, rejects stale
responses after reconnecting, and publishes lock-free snapshots for gameplay
systems that need to align short windows such as ability validation.

Call `ClockSync::poll_request` once per frame to respect the configured sync
interval without paying a per-frame allocation or lock cost. Read synchronized
time with `ClockSync::server_time_at` or `ClockSync::client_time_at`.

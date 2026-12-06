# Bevy Leaderboard

[![License](https://img.shields.io/badge/license-MIT%2FApache-blue.svg)](https://github.com/bevyengine/bevy#license)
[![Crates.io](https://img.shields.io/crates/v/bevy_leaderboard.svg)](https://crates.io/crates/bevy_leaderboard)
[![Downloads](https://img.shields.io/crates/d/bevy_leaderboard.svg)](https://crates.io/crates/bevy_leaderboard)
[![Docs](https://img.shields.io/docsrs/bevy_leaderboard/latest)](https://docs.rs/bevy_leaderboard/latest/bevy_leaderboard/)

Deterministic, season-partitioned leaderboards for Bevy.

Scores are ordered by season, descending score, ascending submission time, and finally
ascending competitor ID. Rankings are rebuilt as one index whenever a season resets.

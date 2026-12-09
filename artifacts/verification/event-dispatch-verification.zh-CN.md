# 触发区事件分发组件验收记录

## 交付内容

- 核心组件：`crates/bevy_ecs/src/event/trigger_dispatch.rs:440`
  - `TriggerDispatcher<S>`：注册源、边沿状态机、去重、订阅表、统计和分发。
  - `DispatchOutcome<S>`：`Dispatched` / `Duplicate` / `Rejected` 三种可观测结果。
  - `DispatcherConfig::with_max_subscribers`：订阅者硬上限，默认 256。
  - `SubscriberId` / `RegistrationKey` / `Subscription`：ID、幂等注册和 RAII 退订。
  - `TriggerDispatcherResource`：可直接插入 Bevy `World` 的 `Entity` 键资源包装。
- 单元/并发回归：`crates/bevy_ecs/src/event/trigger_dispatch_tests.rs:31`
- 公开 API 集成测试：`crates/bevy_ecs/tests/trigger_dispatch.rs:17`
- 任务计数示例：`crates/bevy_ecs/examples/trigger_dispatch_quest.rs:20`
- 性能对比示例：`crates/bevy_ecs/examples/trigger_dispatch_perf.rs:96`
- 一键检查脚本：`crates/bevy_ecs/tests/trigger_dispatch/run_checks.sh:1`
- 公共导出：`crates/bevy_ecs/src/event/mod.rs:3`、`crates/bevy_ecs/src/lib.rs:78`

## 需求映射

- 单次进入：只有 `Outside -> Inside` 的 CAS/锁内状态转换生成 `Enter` 事件。
- 同帧多次进入：已在 `Inside` 时后续信号返回 `Duplicate`，不调用订阅者。
- 进入并离开：`Inside -> Outside` 生成一次 `Leave`，随后可再次进入；测试覆盖 200 个完整循环。
- 触发区禁用：禁用后 enter/leave 均返回 `Rejected(SourceDisabled)`；重新启用会重置边沿守卫并允许一次新进入。
- 重复注册：稳定 `RegistrationKey` 重复注册返回同一 ID 并替换回调；匿名注册受硬上限约束。
- 注册后立即销毁：`Subscription` Drop 自动退订；旧 `SubscriberId`、伪造 ID 和已注销源均安全返回 `false`/`UnknownSource`。
- 伪造事件源：未注册或已注销键不创建状态，只增加 `unknown_sources` 统计。
- 订阅者硬上限：达到 `max_subscribers` 后返回 `RegistrationError::CapacityExceeded`，并增加拒绝统计。
- 多线程：所有源状态、订阅表和统计位于同一个 `Mutex<DispatcherInner<_>>` 后；边沿转换与 fanout 线性化。16 线程、300 轮屏障突发测试断言每轮恰好 1 次 enter 和 1 次 leave。
- 性能：分发热路径无堆分配；订阅遍历与原有 `Vec<Box<dyn Fn>>` 同构。性能示例同时输出无锁直连基线和同等加锁旧总线基线。

## 已执行验证

```bash
RUSTUP_HOME=/home/dev/.rustup CARGO_HOME=/home/dev/.cargo \
PATH=/home/dev/.cargo/bin:$PATH \
crates/bevy_ecs/tests/trigger_dispatch/run_checks.sh
```

结果：退出码 0。

- `cargo fmt -p bevy_ecs -- --check`：通过。
- `cargo test -p bevy_ecs --lib event::trigger_dispatch`：11 passed, 0 failed。
- `cargo test -p bevy_ecs --test trigger_dispatch`：4 passed, 0 failed。
- `cargo test -p bevy_ecs --lib`：1042 passed, 0 failed, 3 ignored（既有忽略项）。
- release 组件测试：11 passed；公开集成测试连续 3 次 release 运行均 4 passed。
- 文档测试：`trigger_dispatch.rs` 示例 1 passed。
- `cargo check -p bevy_ecs --lib --no-default-features`：通过。
- `cargo clippy -p bevy_ecs --all-targets`：新增文件无告警；日志中仅剩 `bevy_tasks` 在当前 Clippy 1.100 下的 2 个既有提示。
- 任务示例输出：重复报告合并后 `final quest count: 5/5`。

日志位于 `artifacts/verification/`，包括单元/集成/release/全量 ECS/doctest/格式/Clippy/性能输出和 `run-checks.log`。

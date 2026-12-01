# Acts million-run stress report

- Generated at (Unix seconds): 1796136552
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2303.01s
- Measured throughput: 43.42 workflows/s
- Peak RSS: 2.73 GiB
- Min system available memory: 11.94 GiB
- Process CPU: peak 362.2% / sample mean 305.7%
- System CPU: peak 87.0% / sample mean 75.9%
- Max storage used: 0.32 GiB
- Peak process rows: 1157 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.462s

## Test configuration

- Workload: workflow: init + variable while-loop + expression evaluation + two-way branch + finalize
- Host: linux / x86_64 (4 logical CPUs)
- Concurrency stages: [16]
- Warmup workflows: 100
- Steady-state soak: 0s
- Cleanup drain wait: 300s
- Scheduler workers: 4
- Store shards: 4
- Cache cap: 96
- Scheduler queue cap: 1024
- Store writer queue cap: 1024
- Metric sample interval: 1000ms (each status sample also waits for sysinfo's CPU delta window)
- Per-workflow wait timeout: 120s
- Engine version: 0.1.0
- Store backend: rocksdb (target/stress-results/rocksdb-baseline-store, 4 shards)
- Error-rate gate: 0.000%

Backend selected by --store; connection URLs are not copied into this report; closed-loop load; sampled peaks may understate instantaneous peaks. Run a release build on the target machine.

## Per-phase results

| Phase | Concurrency | Attempted | Completed | Errored | Terminated | Throughput/s | Error rate | Elapsed/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| warmup | 16 | 100 | 100 | 0 | 0 | 63.02 | 0.0000% | 1.59 |

**warmup start API latency (ms)**: p50 3.202 / p90 10.528 / p95 13.480 / p99 17.902 / p99.9 19.535 / max 19.535 / mean 4.743 / stddev 3.786
**warmup end-to-end latency (ms)**: p50 202.286 / p90 427.196 / p95 464.993 / p99 530.819 / p99.9 543.688 / max 543.688 / mean 230.385 / stddev 139.936

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 43.42 | 0.0000% | 2303.01 |

**load-1/1-c16 start API latency (ms)**: p50 4.227 / p90 10.080 / p95 11.856 / p99 15.337 / p99.9 21.134 / max 99.374 / mean 5.470 / stddev 3.158
**load-1/1-c16 end-to-end latency (ms)**: p50 289.823 / p90 773.277 / p95 937.756 / p99 1257.290 / p99.9 1651.497 / max 2230.290 / mean 368.455 / stddev 284.145

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 36.24 | 0.0000% | 2.76 |

**post-stress-smoke start API latency (ms)**: p50 5.736 / p90 12.148 / p95 13.197 / p99 13.877 / p99.9 14.453 / max 14.453 / mean 7.068 / stddev 3.431
**post-stress-smoke end-to-end latency (ms)**: p50 300.617 / p90 852.970 / p95 986.137 / p99 1079.728 / p99.9 1128.445 / max 1128.445 / mean 402.544 / stddev 282.928

## Metric definitions and limitations

- Each run's `input` varies 0–9, so the while-loop length and both branches are exercised.
- The report keeps status metrics only; it never copies `SystemStatus.config`, so credentials in configuration cannot leak into a report.
- start API latency: from the `proc:start` call until a durable run handle is returned.
- end-to-end latency: from submission until `RunHandle::wait` observes a terminal outcome, including queueing and execution.
- workflows/s: completed runs divided by the phase's wall-clock time; errored and terminated runs do not count.
- Percentiles use nearest-rank; stddev is the sample standard deviation.
- CPU/RSS/storage/process counts/background loop health come from the engine's `sys:status`; each CPU sample waits for sysinfo's minimum CPU delta window, so the actual sampling interval is at least `sample-ms` and the sampler itself adds some overhead. Peaks are sample points, not continuous peak values. Collection failures are counted and fail the PASS gate.
- This is a closed-loop load: each worker submits its next run only after the previous one finished; it is not a fixed-arrival-rate open-loop model.
- The backend is selected by `--store`: `sled` (default, `./data`), `memory`, `sqlite` (file in `--store-url` or `<output>/stress.sqlite`), or `postgres` (URL in `--store-url` or `DATABASE_URL`; never copied into this report). `sled` acknowledges before fsync and flushes in the background every 50ms, so a crash can lose that window (and the measured throughput excludes the final shutdown flush); SQLite/Postgres make each commit durable before it returns; `memory` isolates engine cost from storage cost.
- PASS means the measured target was submitted and every measured/soak/post-stress phase stayed under the error-rate gate, with no wait timeouts, a complete post-stress smoke run, healthy background loops and successful metric collection. A few failures under the gate are still reported. Use `--max-error-rate-pct 0` for strict zero-failure gating. PASS is not a performance SLO claim for every workload.

## Output files

- `report.json`: full structured report.
- `metrics.csv`: system resource and background health time series.
- `report.md`: this report.
- `trace.log`: tracing log for this run (controlled by `--log-level` / `ACTS_LOG`, default `info`; use `acts=debug,acts_example_stress=debug` for bottleneck analysis and `acts=trace` to see every operation's worker lane. Each `scheduler lane executing operation` line is one plan transition; count them per pid to measure transitions/workflow).

# Acts million-run stress report

- Generated at (Unix seconds): 1796224575
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2596.87s
- Measured throughput: 38.51 workflows/s
- Peak RSS: 2.77 GiB
- Min system available memory: 11.90 GiB
- Process CPU: peak 373.3% / sample mean 319.0%
- System CPU: peak 91.1% / sample mean 79.4%
- Max storage used: 0.31 GiB
- Peak process rows: 1110 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.632s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 72.63 | 0.0000% | 1.38 |

**warmup start API latency (ms)**: p50 3.030 / p90 13.137 / p95 14.216 / p99 15.634 / p99.9 16.262 / max 16.262 / mean 4.711 / stddev 4.048
**warmup end-to-end latency (ms)**: p50 193.679 / p90 337.720 / p95 391.875 / p99 455.761 / p99.9 483.799 / max 483.799 / mean 202.823 / stddev 95.273

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 38.51 | 0.0000% | 2596.87 |

**load-1/1-c16 start API latency (ms)**: p50 4.716 / p90 10.873 / p95 12.604 / p99 15.625 / p99.9 20.131 / max 416.294 / mean 6.062 / stddev 3.516
**load-1/1-c16 end-to-end latency (ms)**: p50 338.678 / p90 851.432 / p95 1027.196 / p99 1369.041 / p99.9 1698.432 / max 2073.085 / mean 415.474 / stddev 306.660

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 39.31 | 0.0000% | 2.54 |

**post-stress-smoke start API latency (ms)**: p50 4.488 / p90 9.866 / p95 10.384 / p99 12.347 / p99.9 12.438 / max 12.438 / mean 5.918 / stddev 2.710
**post-stress-smoke end-to-end latency (ms)**: p50 296.089 / p90 850.925 / p95 942.273 / p99 1038.360 / p99.9 1079.186 / max 1079.186 / mean 381.556 / stddev 284.901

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

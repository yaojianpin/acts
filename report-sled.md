# Acts million-run stress report

- Generated at (Unix seconds): 1798670398
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2409.81s
- Measured throughput: 41.50 workflows/s
- Peak RSS: 0.69 GiB
- Min system available memory: 13.91 GiB
- Process CPU: peak 326.3% / sample mean 287.4%
- System CPU: peak 81.5% / sample mean 74.1%
- Max storage used: 0.66 GiB
- Peak process rows: 679 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.001s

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
- Store backend: sled (target/stress-results/sled-baseline-store, 4 shards, 50ms flush)
- Error-rate gate: 0.000%

Backend selected by --store; connection URLs are not copied into this report; closed-loop load; sampled peaks may understate instantaneous peaks. Run a release build on the target machine.

## Per-phase results

| Phase | Concurrency | Attempted | Completed | Errored | Terminated | Throughput/s | Error rate | Elapsed/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| warmup | 16 | 100 | 100 | 0 | 0 | 44.82 | 0.0000% | 2.23 |

**warmup start API latency (ms)**: p50 8.589 / p90 21.053 / p95 27.857 / p99 36.456 / p99.9 37.142 / max 37.142 / mean 10.920 / stddev 6.989
**warmup end-to-end latency (ms)**: p50 254.279 / p90 691.789 / p95 809.045 / p99 1023.295 / p99.9 1066.823 / max 1066.823 / mean 337.911 / stddev 233.050

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 41.50 | 0.0000% | 2409.81 |

**load-1/1-c16 start API latency (ms)**: p50 8.339 / p90 11.167 / p95 12.073 / p99 13.935 / p99.9 16.678 / max 364.089 / mean 8.522 / stddev 2.381
**load-1/1-c16 end-to-end latency (ms)**: p50 324.943 / p90 770.231 / p95 907.715 / p99 1158.931 / p99.9 1387.316 / max 1609.539 / mean 385.556 / stddev 265.808

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 43.90 | 0.0000% | 2.28 |

**post-stress-smoke start API latency (ms)**: p50 8.213 / p90 19.700 / p95 22.107 / p99 25.026 / p99.9 25.262 / max 25.262 / mean 10.031 / stddev 5.004
**post-stress-smoke end-to-end latency (ms)**: p50 281.144 / p90 654.867 / p95 782.404 / p99 899.641 / p99.9 966.629 / max 966.629 / mean 346.243 / stddev 210.542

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

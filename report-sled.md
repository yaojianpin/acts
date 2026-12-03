# Acts million-run stress report

- Generated at (Unix seconds): 1796306981
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2252.45s
- Measured throughput: 44.40 workflows/s
- Peak RSS: 1.15 GiB
- Min system available memory: 13.22 GiB
- Process CPU: peak 349.3% / sample mean 305.4%
- System CPU: peak 82.5% / sample mean 74.9%
- Max storage used: 1.43 GiB
- Peak process rows: 790 (active 16)
- Process rows at the end (after the cleanup wait, when configured): 0
- Residual aggregate documents: 0
- Residual index documents: 0
- Logical CPUs: 4
- Degraded health samples: 0
- Metric collection failures: 0
- Engine shutdown: 0.000s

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
| warmup | 16 | 100 | 100 | 0 | 0 | 52.13 | 0.0000% | 1.92 |

**warmup start API latency (ms)**: p50 4.761 / p90 11.588 / p95 13.290 / p99 14.071 / p99.9 14.147 / max 14.147 / mean 5.799 / stddev 2.963
**warmup end-to-end latency (ms)**: p50 290.246 / p90 466.267 / p95 547.933 / p99 595.261 / p99.9 664.002 / max 664.002 / mean 288.436 / stddev 144.398

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 44.40 | 0.0000% | 2252.45 |

**load-1/1-c16 start API latency (ms)**: p50 5.219 / p90 7.047 / p95 7.655 / p99 8.874 / p99.9 10.551 / max 370.178 / mean 5.368 / stddev 2.133
**load-1/1-c16 end-to-end latency (ms)**: p50 299.369 / p90 728.393 / p95 862.938 / p99 1083.655 / p99.9 1273.360 / max 1503.605 / mean 360.369 / stddev 251.972

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 44.98 | 0.0000% | 2.22 |

**post-stress-smoke start API latency (ms)**: p50 5.283 / p90 14.096 / p95 16.936 / p99 17.856 / p99.9 18.596 / max 18.596 / mean 6.712 / stddev 3.976
**post-stress-smoke end-to-end latency (ms)**: p50 306.312 / p90 591.608 / p95 623.662 / p99 667.437 / p99.9 714.405 / max 714.405 / mean 334.329 / stddev 171.521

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

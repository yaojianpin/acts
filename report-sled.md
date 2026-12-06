# Acts million-run stress report

- Generated at (Unix seconds): 1796594292
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 1621.13s
- Measured throughput: 61.69 workflows/s
- Peak RSS: 0.73 GiB
- Min system available memory: 13.69 GiB
- Process CPU: peak 340.5% / sample mean 308.9%
- System CPU: peak 82.1% / sample mean 75.6%
- Max storage used: 1.00 GiB
- Peak process rows: 1016 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 69.21 | 0.0000% | 1.44 |

**warmup start API latency (ms)**: p50 5.405 / p90 15.757 / p95 20.719 / p99 25.091 / p99.9 26.053 / max 26.053 / mean 7.498 / stddev 5.357
**warmup end-to-end latency (ms)**: p50 177.426 / p90 398.968 / p95 429.029 / p99 517.029 / p99.9 529.736 / max 529.736 / mean 220.161 / stddev 111.175

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 61.69 | 0.0000% | 1621.13 |

**load-1/1-c16 start API latency (ms)**: p50 5.386 / p90 7.325 / p95 7.940 / p99 9.161 / p99.9 10.954 / max 340.172 / mean 5.510 / stddev 1.824
**load-1/1-c16 end-to-end latency (ms)**: p50 216.387 / p90 522.196 / p95 619.327 / p99 791.846 / p99.9 959.310 / max 1087.766 / mean 259.354 / stddev 181.672

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 54.92 | 0.0000% | 1.82 |

**post-stress-smoke start API latency (ms)**: p50 5.986 / p90 12.450 / p95 18.132 / p99 20.196 / p99.9 20.706 / max 20.706 / mean 7.509 / stddev 3.992
**post-stress-smoke end-to-end latency (ms)**: p50 251.267 / p90 493.244 / p95 577.320 / p99 612.773 / p99.9 669.116 / max 669.116 / mean 279.725 / stddev 153.779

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

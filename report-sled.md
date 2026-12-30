# Acts million-run stress report

- Generated at (Unix seconds): 1798641969
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2034.44s
- Measured throughput: 49.15 workflows/s
- Peak RSS: 0.71 GiB
- Min system available memory: 13.86 GiB
- Process CPU: peak 314.7% / sample mean 283.0%
- System CPU: peak 78.2% / sample mean 69.1%
- Max storage used: 0.72 GiB
- Peak process rows: 828 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 55.39 | 0.0000% | 1.81 |

**warmup start API latency (ms)**: p50 6.258 / p90 16.678 / p95 22.037 / p99 31.110 / p99.9 36.290 / max 36.290 / mean 8.385 / stddev 5.867
**warmup end-to-end latency (ms)**: p50 144.569 / p90 648.018 / p95 740.950 / p99 843.735 / p99.9 915.360 / max 915.360 / mean 268.206 / stddev 240.680

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 49.15 | 0.0000% | 2034.44 |

**load-1/1-c16 start API latency (ms)**: p50 7.857 / p90 10.612 / p95 11.516 / p99 13.428 / p99.9 16.329 / max 196.093 / mean 8.098 / stddev 2.054
**load-1/1-c16 end-to-end latency (ms)**: p50 272.952 / p90 649.538 / p95 769.299 / p99 994.225 / p99.9 1213.033 / max 1409.833 / mean 325.483 / stddev 225.413

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 55.28 | 0.0000% | 1.81 |

**post-stress-smoke start API latency (ms)**: p50 6.972 / p90 19.453 / p95 21.859 / p99 24.435 / p99.9 24.580 / max 24.580 / mean 9.063 / stddev 5.265
**post-stress-smoke end-to-end latency (ms)**: p50 264.941 / p90 457.375 / p95 528.805 / p99 593.691 / p99.9 609.583 / max 609.583 / mean 272.601 / stddev 137.426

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

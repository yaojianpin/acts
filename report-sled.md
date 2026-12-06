# Acts million-run stress report

- Generated at (Unix seconds): 1796566549
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 2459.28s
- Measured throughput: 40.66 workflows/s
- Peak RSS: 0.70 GiB
- Min system available memory: 13.96 GiB
- Process CPU: peak 352.6% / sample mean 314.4%
- System CPU: peak 87.2% / sample mean 79.8%
- Max storage used: 0.70 GiB
- Peak process rows: 683 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 43.81 | 0.0000% | 2.28 |

**warmup start API latency (ms)**: p50 9.655 / p90 22.710 / p95 23.894 / p99 27.655 / p99.9 29.925 / max 29.925 / mean 11.654 / stddev 5.777
**warmup end-to-end latency (ms)**: p50 325.149 / p90 557.012 / p95 658.198 / p99 715.006 / p99.9 755.321 / max 755.321 / mean 341.307 / stddev 166.583

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 40.66 | 0.0000% | 2459.28 |

**load-1/1-c16 start API latency (ms)**: p50 8.572 / p90 11.655 / p95 12.698 / p99 15.057 / p99.9 19.270 / max 32.302 / mean 8.800 / stddev 2.204
**load-1/1-c16 end-to-end latency (ms)**: p50 326.342 / p90 792.909 / p95 941.077 / p99 1211.876 / p99.9 1481.372 / max 1815.378 / mean 393.464 / stddev 276.218

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 35.71 | 0.0000% | 2.80 |

**post-stress-smoke start API latency (ms)**: p50 9.876 / p90 21.744 / p95 27.510 / p99 29.052 / p99.9 29.214 / max 29.214 / mean 12.071 / stddev 5.842
**post-stress-smoke end-to-end latency (ms)**: p50 394.211 / p90 696.842 / p95 765.724 / p99 964.893 / p99.9 1017.145 / max 1017.145 / mean 413.976 / stddev 211.085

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

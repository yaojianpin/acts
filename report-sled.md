# Acts million-run stress report

- Generated at (Unix seconds): 1796621286
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 1663.50s
- Measured throughput: 60.11 workflows/s
- Peak RSS: 0.74 GiB
- Min system available memory: 13.69 GiB
- Process CPU: peak 344.4% / sample mean 306.9%
- System CPU: peak 81.8% / sample mean 75.7%
- Max storage used: 0.97 GiB
- Peak process rows: 966 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 66.97 | 0.0000% | 1.49 |

**warmup start API latency (ms)**: p50 4.869 / p90 12.661 / p95 14.940 / p99 16.722 / p99.9 16.934 / max 16.934 / mean 6.288 / stddev 3.684
**warmup end-to-end latency (ms)**: p50 218.039 / p90 383.977 / p95 434.470 / p99 487.962 / p99.9 504.488 / max 504.488 / mean 228.596 / stddev 115.395

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 60.11 | 0.0000% | 1663.50 |

**load-1/1-c16 start API latency (ms)**: p50 5.575 / p90 7.559 / p95 8.191 / p99 9.440 / p99.9 11.437 / max 355.404 / mean 5.698 / stddev 2.112
**load-1/1-c16 end-to-end latency (ms)**: p50 222.904 / p90 534.427 / p95 634.466 / p99 805.125 / p99.9 982.631 / max 1184.064 / mean 266.136 / stddev 185.241

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 51.78 | 0.0000% | 1.93 |

**post-stress-smoke start API latency (ms)**: p50 7.070 / p90 13.594 / p95 15.694 / p99 17.605 / p99.9 18.965 / max 18.965 / mean 7.924 / stddev 3.346
**post-stress-smoke end-to-end latency (ms)**: p50 260.419 / p90 500.895 / p95 579.401 / p99 694.490 / p99.9 750.305 / max 750.305 / mean 290.125 / stddev 158.356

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

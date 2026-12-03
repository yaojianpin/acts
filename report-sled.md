# Acts million-run stress report

- Generated at (Unix seconds): 1796323888
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 3020.70s
- Measured throughput: 33.10 workflows/s
- Peak RSS: 1.12 GiB
- Min system available memory: 13.56 GiB
- Process CPU: peak 351.4% / sample mean 315.2%
- System CPU: peak 87.2% / sample mean 79.9%
- Max storage used: 0.98 GiB
- Peak process rows: 576 (active 16)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 35.72 | 0.0000% | 2.80 |

**warmup start API latency (ms)**: p50 6.537 / p90 16.165 / p95 18.031 / p99 25.371 / p99.9 25.467 / max 25.467 / mean 8.308 / stddev 4.909
**warmup end-to-end latency (ms)**: p50 281.817 / p90 922.962 / p95 1132.519 / p99 1251.056 / p99.9 1269.275 / max 1269.275 / mean 420.239 / stddev 347.505

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 33.10 | 0.0000% | 3020.70 |

**load-1/1-c16 start API latency (ms)**: p50 7.094 / p90 9.420 / p95 10.187 / p99 11.777 / p99.9 14.316 / max 50.130 / mean 7.269 / stddev 1.643
**load-1/1-c16 end-to-end latency (ms)**: p50 402.469 / p90 974.601 / p95 1155.284 / p99 1457.387 / p99.9 1679.470 / max 2238.124 / mean 483.271 / stddev 337.261

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 31.99 | 0.0000% | 3.13 |

**post-stress-smoke start API latency (ms)**: p50 7.936 / p90 22.958 / p95 24.503 / p99 29.655 / p99.9 30.013 / max 30.013 / mean 10.219 / stddev 6.395
**post-stress-smoke end-to-end latency (ms)**: p50 429.949 / p90 837.433 / p95 932.754 / p99 1060.323 / p99.9 1096.370 / max 1096.370 / mean 472.732 / stddev 247.128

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

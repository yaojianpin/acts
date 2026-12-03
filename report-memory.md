# Acts million-run stress report

- Generated at (Unix seconds): 1796322156
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 1236.52s
- Measured throughput: 80.87 workflows/s
- Peak RSS: 0.26 GiB
- Min system available memory: 14.39 GiB
- Process CPU: peak 382.6% / sample mean 301.5%
- System CPU: peak 95.3% / sample mean 76.4%
- Max storage used: 0.16 GiB
- Peak process rows: 1694 (active 18)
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
- Store shards: 1
- Cache cap: 96
- Scheduler queue cap: 1024
- Store writer queue cap: 1024
- Metric sample interval: 1000ms (each status sample also waits for sysinfo's CPU delta window)
- Per-workflow wait timeout: 120s
- Engine version: 0.1.0
- Store backend: memory
- Error-rate gate: 0.000%

Backend selected by --store; connection URLs are not copied into this report; closed-loop load; sampled peaks may understate instantaneous peaks. Run a release build on the target machine.

## Per-phase results

| Phase | Concurrency | Attempted | Completed | Errored | Terminated | Throughput/s | Error rate | Elapsed/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| warmup | 16 | 100 | 100 | 0 | 0 | 150.71 | 0.0000% | 0.66 |

**warmup start API latency (ms)**: p50 0.842 / p90 1.211 / p95 1.297 / p99 2.462 / p99.9 8.006 / max 8.006 / mean 0.987 / stddev 0.747
**warmup end-to-end latency (ms)**: p50 79.245 / p90 188.051 / p95 220.183 / p99 232.858 / p99.9 254.820 / max 254.820 / mean 98.314 / stddev 64.172

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 80.87 | 0.0000% | 1236.52 |

**load-1/1-c16 start API latency (ms)**: p50 1.286 / p90 2.833 / p95 4.074 / p99 6.282 / p99.9 46.789 / max 224.410 / mean 1.767 / stddev 2.980
**load-1/1-c16 end-to-end latency (ms)**: p50 151.693 / p90 415.191 / p95 530.533 / p99 788.962 / p99.9 1130.342 / max 1557.134 / mean 197.834 / stddev 167.021

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 76.22 | 0.0000% | 1.31 |

**post-stress-smoke start API latency (ms)**: p50 1.502 / p90 2.131 / p95 2.521 / p99 43.305 / p99.9 62.330 / max 62.330 / mean 2.722 / stddev 7.519
**post-stress-smoke end-to-end latency (ms)**: p50 168.598 / p90 357.708 / p95 421.212 / p99 491.481 / p99.9 495.400 / max 495.400 / mean 190.247 / stddev 115.423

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

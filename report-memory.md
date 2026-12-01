# Acts million-run stress report

- Generated at (Unix seconds): 1796135196
- Result: **PASS**
- Measured attempts: 100000
- Measured completed: 100000
- Measured errored: 0
- Measured terminated: 0
- Measured error rate: 0.0000%
- Measured elapsed: 956.08s
- Measured throughput: 104.59 workflows/s
- Peak RSS: 0.44 GiB
- Min system available memory: 14.26 GiB
- Process CPU: peak 374.7% / sample mean 266.3%
- System CPU: peak 94.9% / sample mean 67.8%
- Max storage used: 0.28 GiB
- Peak process rows: 3031 (active 18)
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
| warmup | 16 | 100 | 100 | 0 | 0 | 254.19 | 0.0000% | 0.39 |

**warmup start API latency (ms)**: p50 0.514 / p90 0.877 / p95 1.464 / p99 2.021 / p99.9 2.424 / max 2.424 / mean 0.627 / stddev 0.358
**warmup end-to-end latency (ms)**: p50 52.061 / p90 97.162 / p95 112.015 / p99 137.959 / p99.9 138.332 / max 138.332 / mean 56.645 / stddev 30.739

| load-1/1-c16 | 16 | 100000 | 100000 | 0 | 0 | 104.59 | 0.0000% | 956.08 |

**load-1/1-c16 start API latency (ms)**: p50 0.847 / p90 3.482 / p95 5.599 / p99 8.238 / p99.9 45.794 / max 184.906 / mean 1.578 / stddev 3.211
**load-1/1-c16 end-to-end latency (ms)**: p50 97.833 / p90 353.179 / p95 495.605 / p99 825.347 / p99.9 1244.248 / max 1705.934 / mean 152.961 / stddev 166.785

| post-stress-smoke | 16 | 100 | 100 | 0 | 0 | 56.10 | 0.0000% | 1.78 |

**post-stress-smoke start API latency (ms)**: p50 1.320 / p90 5.043 / p95 5.354 / p99 5.942 / p99.9 10.092 / max 10.092 / mean 2.499 / stddev 1.950
**post-stress-smoke end-to-end latency (ms)**: p50 275.556 / p90 465.204 / p95 500.267 / p99 582.649 / p99.9 592.231 / max 592.231 / mean 270.158 / stddev 145.114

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
